//! Where an agent's MCP servers are configured, read the way the agent
//! reads them, so Orbit can open its own client to the server a tool call
//! went to.
//!
//! * **Claude Code**: the project's local servers (`projects[<cwd>]` in
//!   `.claude.json`), then the project's `.mcp.json`, then the user's
//!   (`mcpServers` in `.claude.json`). `.claude.json` is in the instance's
//!   config folder when it has one, else the home folder. `${VAR}` and
//!   `${VAR:-default}` are expanded as Claude Code does.
//! * **Codex**: `[mcp_servers.<name>]` in `config.toml` of the instance's
//!   config folder, else `~/.codex`.
//! * **ACP agents** (Gemini CLI, Qwen Code and the like): `mcpServers` in
//!   the project's `.gemini/settings.json` or `.qwen/settings.json`, then
//!   the user's.
//!
//! Only what the agent itself would start is read; nothing is written.

use std::path::{Path, PathBuf};

use orbit_proto::ProviderKind;
use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};

/// How to reach a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transport {
    Stdio { command: String, args: Vec<String>, env: Vec<(String, String)>, cwd: Option<PathBuf> },
    /// Streamable HTTP or SSE.
    Http { url: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    pub name: String,
    pub transport: Transport,
}

/// Where to look.
#[derive(Clone, Debug)]
pub struct Sources {
    pub kind: ProviderKind,
    /// The instance's own config folder, if it has one.
    pub config_dir: Option<PathBuf>,
    pub home: Option<PathBuf>,
    /// The thread's working folder.
    pub cwd: PathBuf,
}

/// Every server the agent of `sources` knows, highest precedence first,
/// one per name.
pub fn servers(sources: &Sources, env: &dyn Fn(&str) -> Option<String>) -> Vec<ServerConfig> {
    let mut out: Vec<ServerConfig> = Vec::new();
    let mut add = |list: Vec<ServerConfig>| {
        for server in list {
            if !out.iter().any(|s| s.name == server.name) {
                out.push(server);
            }
        }
    };
    let home = sources.home.clone();
    match sources.kind {
        ProviderKind::Claude => {
            let file = sources.config_dir.clone().or(home).map(|d| d.join(".claude.json"));
            let claude = file.as_deref().and_then(read_json);
            if let Some(claude) = &claude {
                let cwd = sources.cwd.display().to_string();
                if let Some(project) = claude.get("projects").and_then(|p| p.get(&cwd)) {
                    add(json_servers(project.get("mcpServers"), env));
                }
            }
            add(json_servers(read_json(&sources.cwd.join(".mcp.json")).as_ref().and_then(|v| v.get("mcpServers")), env));
            if let Some(claude) = &claude {
                add(json_servers(claude.get("mcpServers"), env));
            }
        }
        ProviderKind::Codex => {
            let dir = sources.config_dir.clone().or_else(|| home.map(|h| h.join(".codex")));
            if let Some(text) = dir.and_then(|d| std::fs::read_to_string(d.join("config.toml")).ok()) {
                add(toml_servers(&text));
            }
        }
        _ => {
            for folder in [".gemini", ".qwen"] {
                let project = read_json(&sources.cwd.join(folder).join("settings.json"));
                add(json_servers(project.as_ref().and_then(|v| v.get("mcpServers")), env));
            }
            for folder in [".gemini", ".qwen"] {
                let user = home.as_ref().and_then(|h| read_json(&h.join(folder).join("settings.json")));
                add(json_servers(user.as_ref().and_then(|v| v.get("mcpServers")), env));
            }
        }
    }
    out
}

fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    sonic_rs::from_str(&text).ok()
}

/// `{"name": {"command", "args", "env", "cwd"} | {"url" | "httpUrl"}}`.
fn json_servers(map: Option<&Value>, env: &dyn Fn(&str) -> Option<String>) -> Vec<ServerConfig> {
    let Some(map) = map.and_then(|m| m.as_object()) else { return Vec::new() };
    let mut out = Vec::new();
    for (name, server) in map.iter() {
        if server.get("disabled").and_then(|d| d.as_bool()) == Some(true) {
            continue;
        }
        let text = |key: &str| server.get(key).and_then(|v| v.as_str()).map(|s| expand(s, env));
        let transport = if let Some(command) = text("command") {
            let args = server
                .get("args")
                .and_then(|a| a.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str()).map(|s| expand(s, env)).collect())
                .unwrap_or_default();
            let vars = server
                .get("env")
                .and_then(|e| e.as_object())
                .map(|e| e.iter().filter_map(|(k, v)| Some((k.to_owned(), expand(v.as_str()?, env)))).collect())
                .unwrap_or_default();
            Transport::Stdio { command, args, env: vars, cwd: text("cwd").map(PathBuf::from) }
        } else if let Some(url) = text("url").or_else(|| text("httpUrl")) {
            Transport::Http { url }
        } else {
            continue;
        };
        out.push(ServerConfig { name: name.to_owned(), transport });
    }
    out
}

fn toml_servers(text: &str) -> Vec<ServerConfig> {
    let Ok(doc) = text.parse::<toml::Table>() else { return Vec::new() };
    let Some(map) = doc.get("mcp_servers").and_then(|m| m.as_table()) else { return Vec::new() };
    let mut out = Vec::new();
    for (name, server) in map {
        let Some(server) = server.as_table() else { continue };
        if server.get("enabled").and_then(|e| e.as_bool()) == Some(false) {
            continue;
        }
        let transport = if let Some(command) = server.get("command").and_then(|c| c.as_str()) {
            let args = server
                .get("args")
                .and_then(|a| a.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str()).map(str::to_owned).collect())
                .unwrap_or_default();
            let env = server
                .get("env")
                .and_then(|e| e.as_table())
                .map(|e| e.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect())
                .unwrap_or_default();
            let cwd = server.get("cwd").and_then(|c| c.as_str()).map(PathBuf::from);
            Transport::Stdio { command: command.to_owned(), args, env, cwd }
        } else if let Some(url) = server.get("url").and_then(|u| u.as_str()) {
            Transport::Http { url: url.to_owned() }
        } else {
            continue;
        };
        out.push(ServerConfig { name: name.clone(), transport });
    }
    out
}

/// Expands `${VAR}` and `${VAR:-default}`; an unset variable without a
/// default is left as written, as Claude Code leaves it.
pub fn expand(text: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &after[..end];
        let (name, default) = match inner.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (inner, None),
        };
        match env(name).or_else(|| default.map(str::to_owned)) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&rest[start..start + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// How Claude Code writes a server or tool name into `mcp__<server>__<tool>`:
/// anything but letters, digits, `_` and `-` becomes `_`.
pub fn tool_name_part(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// The server a `mcp__<server>__<tool>` call went to and the tool part,
/// matching the longest server name (raw or as Claude Code writes it).
pub fn server_for_call<'a>(servers: &'a [ServerConfig], call_name: &str) -> Option<(&'a ServerConfig, String)> {
    let rest = call_name.strip_prefix("mcp__")?;
    servers
        .iter()
        .filter_map(|s| {
            [s.name.clone(), tool_name_part(&s.name)]
                .into_iter()
                .find_map(|prefix| rest.strip_prefix(&prefix)?.strip_prefix("__").map(|tool| (prefix.len(), tool.to_owned())))
                .map(|(len, tool)| (len, s, tool))
        })
        .max_by_key(|(len, _, _)| *len)
        .map(|(_, server, tool)| (server, tool))
}

/// Whether a server's tool `name` is the `part` of a call's name.
pub fn tool_matches(name: &str, part: &str) -> bool {
    name == part || tool_name_part(name) == part
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn stdio(command: &str) -> Transport {
        Transport::Stdio { command: command.into(), args: Vec::new(), env: Vec::new(), cwd: None }
    }

    #[test]
    fn claude_reads_local_then_project_then_user_servers() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let cwd = project.path().display().to_string();
        let claude = format!(
            r#"{{"mcpServers": {{"charts": {{"command": "user-charts"}}, "notes": {{"type": "http", "url": "https://notes.example.com/mcp"}}}},
               "projects": {{"{}": {{"mcpServers": {{"charts": {{"command": "local-charts", "args": ["--port", "${{PORT:-7}}"]}}}}}}}}}}"#,
            cwd.replace('\\', "\\\\")
        );
        std::fs::write(home.path().join(".claude.json"), claude).unwrap();
        std::fs::write(project.path().join(".mcp.json"), r#"{"mcpServers": {"db": {"command": "db-mcp", "env": {"TOKEN": "${DB_TOKEN}"}}}}"#).unwrap();
        let sources = Sources { kind: ProviderKind::Claude, config_dir: None, home: Some(home.path().into()), cwd: project.path().into() };
        let env = |name: &str| (name == "DB_TOKEN").then(|| "secret".to_owned());
        let list = servers(&sources, &env);
        let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["charts", "db", "notes"]);
        assert_eq!(
            list[0].transport,
            Transport::Stdio { command: "local-charts".into(), args: vec!["--port".into(), "7".into()], env: vec![], cwd: None }
        );
        let Transport::Stdio { env, .. } = &list[1].transport else { panic!() };
        assert_eq!(env, &[("TOKEN".to_owned(), "secret".to_owned())]);
        assert_eq!(list[2].transport, Transport::Http { url: "https://notes.example.com/mcp".into() });
    }

    #[test]
    fn codex_reads_its_config_toml() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".codex")).unwrap();
        std::fs::write(
            home.path().join(".codex/config.toml"),
            "[mcp_servers.charts]\ncommand = \"charts-mcp\"\nargs = [\"serve\"]\nenv = { A = \"1\" }\n\n[mcp_servers.off]\ncommand = \"x\"\nenabled = false\n",
        )
        .unwrap();
        let sources = Sources { kind: ProviderKind::Codex, config_dir: None, home: Some(home.path().into()), cwd: home.path().into() };
        let list = servers(&sources, &no_env);
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0].transport,
            Transport::Stdio { command: "charts-mcp".into(), args: vec!["serve".into()], env: vec![("A".into(), "1".into())], cwd: None }
        );
    }

    #[test]
    fn acp_agents_read_gemini_style_settings() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".gemini")).unwrap();
        std::fs::write(home.path().join(".gemini/settings.json"), r#"{"mcpServers": {"charts": {"command": "c", "cwd": "/srv"}}}"#).unwrap();
        let sources = Sources { kind: ProviderKind::Acp, config_dir: None, home: Some(home.path().into()), cwd: home.path().join("none") };
        let list = servers(&sources, &no_env);
        assert_eq!(list[0].transport, Transport::Stdio { command: "c".into(), args: vec![], env: vec![], cwd: Some("/srv".into()) });
    }

    #[test]
    fn calls_are_matched_to_their_server_and_tool() {
        let list = vec![
            ServerConfig { name: "charts".into(), transport: stdio("a") },
            ServerConfig { name: "charts__pro".into(), transport: stdio("b") },
            ServerConfig { name: "my.server".into(), transport: stdio("c") },
        ];
        let (server, tool) = server_for_call(&list, "mcp__charts__plot").unwrap();
        assert_eq!((server.name.as_str(), tool.as_str()), ("charts", "plot"));
        let (server, tool) = server_for_call(&list, "mcp__charts__pro__plot").unwrap();
        assert_eq!((server.name.as_str(), tool.as_str()), ("charts__pro", "plot"), "the longest name wins");
        let (server, _) = server_for_call(&list, "mcp__my_server__go").unwrap();
        assert_eq!(server.name, "my.server", "as Claude Code writes the name");
        assert!(server_for_call(&list, "Bash").is_none());
        assert!(tool_matches("draw.chart", "draw_chart"));
    }

    #[test]
    fn unset_variables_without_a_default_stay_as_written() {
        assert_eq!(expand("${NOPE}/x ${A:-b} ${", &no_env), "${NOPE}/x b ${");
    }
}
