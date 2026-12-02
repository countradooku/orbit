//! The ACP agent registry (`agentclientprotocol.com`): reading its index
//! and turning an entry into a provider instance.
//!
//! The index is one JSON document listing agents with a pinned version and
//! up to three ways to run them: an npm package (`npx`), a Python package
//! (`uvx`), or a program archive per platform. Orbit runs packages through
//! their runner, pinned to the registry's exact version, and runs a program
//! only when it is already installed on PATH: it never downloads and
//! unpacks programs itself.
//!
//! Parsing is tolerant per agent: an entry that breaks the registry's own
//! rules (an unpinned package, a plain-http address, an id that isn't a
//! slug) is skipped and the rest are kept.

use orbit_proto::*;
use serde::Deserialize;
use sonic_rs::LazyValue;

/// Where the registry's index is published.
pub const URL: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
/// The largest index Orbit reads.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Agents read from one index.
pub const MAX_AGENTS: usize = 512;

const MAX_DESCRIPTION: usize = 1_024;
const MAX_ARGS: usize = 64;

/// One valid registry entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub authors: Vec<String>,
    pub license: Option<String>,
    pub website: Option<String>,
    pub repository: Option<String>,
    pub icon: Option<String>,
    pub npx: Option<Package>,
    pub uvx: Option<Package>,
    /// Program archives by platform target (`linux-x86_64`, …).
    pub binary: Vec<(String, Program)>,
}

/// A package run by `npx` or `uvx`, with its exact version.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
    /// `name@1.2.3` (`name==1.2.3` for uv).
    pub spec: String,
    pub args: Vec<String>,
    pub env: Vec<EnvVar>,
}

/// A program for one platform.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    /// The command inside the archive (`./goose`, `bin/agent`).
    pub cmd: String,
    pub args: Vec<String>,
    pub env: Vec<EnvVar>,
}

impl Program {
    /// The program's file name, as found on PATH.
    pub fn name(&self) -> &str {
        let cmd = self.cmd.trim_start_matches("./").trim_start_matches(".\\");
        let name = cmd.rsplit(['/', '\\']).next().unwrap_or(cmd);
        name.strip_suffix(".exe").unwrap_or(name)
    }
}

#[derive(Deserialize)]
struct RawIndex<'a> {
    #[serde(borrow)]
    agents: Vec<LazyValue<'a>>,
}

#[derive(Deserialize)]
struct RawAgent {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    authors: Vec<String>,
    license: Option<String>,
    website: Option<String>,
    repository: Option<String>,
    icon: Option<String>,
    #[serde(default)]
    distribution: RawDistribution,
}

#[derive(Deserialize, Default)]
struct RawDistribution {
    npx: Option<RawPackage>,
    uvx: Option<RawPackage>,
    #[serde(default)]
    binary: std::collections::BTreeMap<String, RawProgram>,
}

#[derive(Deserialize)]
struct RawPackage {
    package: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct RawProgram {
    archive: String,
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: std::collections::BTreeMap<String, String>,
}

/// Reads an index. Fails only when the document itself is unreadable;
/// invalid entries are skipped. Sorted by name.
pub fn parse(json: &str) -> Result<Vec<Entry>, String> {
    if json.len() > MAX_BYTES {
        return Err("The registry is larger than Orbit reads.".into());
    }
    let index: RawIndex = sonic_rs::from_str(json).map_err(|e| format!("The registry’s index is unreadable: {e}"))?;
    let mut out: Vec<Entry> = index
        .agents
        .iter()
        .take(MAX_AGENTS)
        .filter_map(|raw| sonic_rs::from_str::<RawAgent>(raw.as_raw_str()).ok().and_then(validate))
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}

fn validate(raw: RawAgent) -> Option<Entry> {
    let name = raw.name.trim();
    let version = raw.version.trim();
    if !is_agent_id(&raw.id) || name.is_empty() || name.len() > 160 || !is_version(version) {
        return None;
    }
    let https = |url: Option<String>| url.filter(|u| is_https(u));
    let package = |p: Option<RawPackage>, uv: bool| {
        p.filter(|p| is_exact_package(&p.package, uv) && p.args.len() <= MAX_ARGS).map(|p| Package {
            spec: p.package,
            args: p.args,
            env: env(p.env),
        })
    };
    let binary: Vec<(String, Program)> = raw
        .distribution
        .binary
        .into_iter()
        .filter(|(_, p)| is_https(&p.archive) && !p.cmd.trim().is_empty() && p.args.len() <= MAX_ARGS)
        .map(|(target, p)| (target, Program { cmd: p.cmd, args: p.args, env: env(p.env) }))
        .collect();
    let npx = package(raw.distribution.npx, false);
    let uvx = package(raw.distribution.uvx, true);
    if npx.is_none() && uvx.is_none() && binary.is_empty() {
        return None;
    }
    Some(Entry {
        id: raw.id,
        name: name.to_owned(),
        version: version.to_owned(),
        description: clip(raw.description.trim(), MAX_DESCRIPTION),
        authors: raw.authors.into_iter().map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).take(16).collect(),
        license: raw.license.map(|l| l.trim().to_owned()).filter(|l| !l.is_empty() && l.len() <= 128),
        website: https(raw.website),
        repository: https(raw.repository),
        icon: https(raw.icon),
        npx,
        uvx,
        binary,
    })
}

fn env(map: std::collections::BTreeMap<String, String>) -> Vec<EnvVar> {
    map.into_iter().filter(|(k, _)| is_env_name(k)).map(|(k, v)| EnvVar::new(k, v)).collect()
}

/// `[a-z0-9][a-z0-9._-]*`, at most 128 characters.
pub fn is_agent_id(id: &str) -> bool {
    id.len() <= 128
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// A version usable as a folder name: no `.` or `..`, no separators.
fn is_version(v: &str) -> bool {
    v.len() <= 128
        && v.starts_with(|c: char| c.is_ascii_alphanumeric())
        && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

fn is_https(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    url.len() <= 2_048 && !host.is_empty() && !host.contains('@') && !url.chars().any(char::is_whitespace)
}

/// `name@1.2.3` or `@scope/name@1.2.3` for npm; `name@1.2.3` or
/// `name==1.2.3` for uv. The version is exact: digits, dots and an
/// optional pre-release or build suffix.
fn is_exact_package(spec: &str, uv: bool) -> bool {
    let split = if uv {
        spec.rfind("==").map(|i| (&spec[..i], &spec[i + 2..])).or_else(|| spec.rfind('@').map(|i| (&spec[..i], &spec[i + 1..])))
    } else {
        spec.rfind('@').filter(|i| *i > 0).map(|i| (&spec[..i], &spec[i + 1..]))
    };
    let Some((name, version)) = split else { return false };
    let version = version.strip_prefix('v').unwrap_or(version);
    let mut core = version.split(['-', '+']).next().unwrap_or("").split('.');
    let exact = core.by_ref().take(3).filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())).count() == 3
        && core.next().is_none();
    let name_ok = !name.is_empty()
        && name.len() <= 214
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '/' | '.' | '_' | '-'))
        && (uv || !name.starts_with('@') || name.matches('/').count() == 1);
    spec.len() <= 256 && exact && name_ok
}

fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut cut = max;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &text[..cut])
}

// ── Running an entry here ────────────────────────────────────────────────

/// What this computer offers for running registry agents.
#[derive(Clone)]
pub struct Host {
    /// The registry's platform target (`linux-x86_64`, `darwin-aarch64`…).
    pub target: Option<String>,
    pub npx: bool,
    pub uvx: bool,
    /// Whether a program of this name is installed.
    pub installed: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl Host {
    /// This computer, looking programs up like agent sessions do. Reads
    /// the disk (and once, the login shell): call off the engine thread.
    pub fn here() -> Host {
        fn installed(name: &str) -> bool {
            super::process::resolve_binary(name, None, &[]).is_some()
        }
        Host { target: platform_target(), npx: installed("npx"), uvx: installed("uvx"), installed: std::sync::Arc::new(installed) }
    }
}

/// The registry's name for this platform, if it has one.
pub fn platform_target() -> Option<String> {
    let os = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        "windows" => "windows",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => return None,
    };
    let musl = os == "linux" && cfg!(target_env = "musl");
    Some(format!("{os}-{arch}{}", if musl { "-musl" } else { "" }))
}

/// The targets to look for, best first: Windows on ARM also runs x86_64
/// builds.
fn candidates(target: &str) -> Vec<String> {
    let mut out = vec![target.to_owned()];
    if target == "windows-aarch64" {
        out.push("windows-x86_64".into());
    }
    out
}

/// How this computer would run `entry`, or why it can't. A program already
/// installed is preferred (it is what the user chose), then an npm
/// package, then a Python one.
pub fn resolve(entry: &Entry, host: &Host) -> Result<RegistryLaunch, String> {
    let program = host
        .target
        .as_deref()
        .map(candidates)
        .unwrap_or_default()
        .into_iter()
        .find_map(|t| entry.binary.iter().find(|(target, _)| *target == t).map(|(_, p)| p));
    if let Some(p) = program
        && (host.installed)(p.name())
    {
        return Ok(RegistryLaunch { runner: RegistryRunner::Binary, binary: p.name().to_owned(), args: p.args.clone(), env: p.env.clone() });
    }
    if let (Some(p), true) = (&entry.npx, host.npx) {
        let mut args = vec!["-y".to_owned(), p.spec.clone()];
        args.extend(p.args.iter().cloned());
        return Ok(RegistryLaunch { runner: RegistryRunner::Npx, binary: "npx".into(), args, env: p.env.clone() });
    }
    if let (Some(p), true) = (&entry.uvx, host.uvx) {
        let mut args = vec![p.spec.clone()];
        args.extend(p.args.iter().cloned());
        return Ok(RegistryLaunch { runner: RegistryRunner::Uvx, binary: "uvx".into(), args, env: p.env.clone() });
    }
    Err(if entry.npx.is_some() {
        "Needs Node.js: install it so npx can run this agent.".to_owned()
    } else if entry.uvx.is_some() {
        "Needs uv: install it so uvx can run this agent.".to_owned()
    } else if let Some(p) = program {
        format!("Install {} first (its program is “{}”); Orbit doesn’t download programs.", entry.name, p.name())
    } else {
        "There’s no build of this agent for this computer.".to_owned()
    })
}

/// The registry's version of the package or program `launch` runs.
pub fn pinned_spec(entry: &Entry, runner: RegistryRunner) -> Option<&str> {
    match runner {
        RegistryRunner::Npx => entry.npx.as_ref().map(|p| p.spec.as_str()),
        RegistryRunner::Uvx => entry.uvx.as_ref().map(|p| p.spec.as_str()),
        RegistryRunner::Binary => None,
    }
}

/// The entry as clients see it.
pub fn describe(entry: &Entry, host: &Host, added: Option<String>) -> RegistryAgent {
    let (launch, unavailable) = match resolve(entry, host) {
        Ok(launch) => (Some(launch), None),
        Err(why) => (None, Some(why)),
    };
    RegistryAgent {
        id: entry.id.clone(),
        name: entry.name.clone(),
        version: entry.version.clone(),
        description: entry.description.clone(),
        authors: entry.authors.clone(),
        license: entry.license.clone(),
        website: entry.website.clone(),
        repository: entry.repository.clone(),
        icon: entry.icon.clone(),
        launch,
        unavailable,
        added,
    }
}

/// An instance id for `agent` that `taken` doesn't hold: the registry id
/// as a slug (`.` becomes `-`, a leading digit gets `acp-`), with `-2`,
/// `-3`… when needed.
pub fn instance_id(agent: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut base: String = agent.chars().map(|c| if c == '.' { '-' } else { c }).collect();
    if !base.starts_with(|c: char| c.is_ascii_alphabetic()) {
        base = format!("acp-{base}");
    }
    base.truncate(56);
    if !taken(&base) {
        return base;
    }
    (2..).map(|n| format!("{base}-{n}")).find(|id| !taken(id)).expect("unbounded")
}

/// The instance that runs `entry` with `launch`.
pub fn instance(id: String, entry: &Entry, launch: &RegistryLaunch) -> ProviderInstance {
    ProviderInstance {
        id,
        kind: ProviderKind::Acp,
        name: entry.name.clone(),
        enabled: true,
        binary: launch.binary.clone(),
        args: launch.args.clone(),
        config_dir: String::new(),
        env: launch.env.clone(),
    }
}

/// `args` with the pinned package `old` replaced by `new`; `None` when the
/// arguments no longer hold it (the user changed them).
pub fn repin(args: &[String], old: &str, new: &str) -> Option<Vec<String>> {
    let at = args.iter().position(|a| a == old)?;
    let mut out = args.to_vec();
    out[at] = new.to_owned();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = include_str!("../../tests/fixtures/acp-registry/registry.json");

    fn host(installed: &'static [&'static str]) -> Host {
        Host {
            target: Some("linux-x86_64".into()),
            npx: installed.contains(&"npx"),
            uvx: installed.contains(&"uvx"),
            installed: std::sync::Arc::new(move |name: &str| installed.contains(&name)),
        }
    }

    #[test]
    fn the_index_parses_and_invalid_entries_are_skipped() {
        let agents = parse(INDEX).unwrap();
        let ids: Vec<&str> = agents.iter().map(|a| a.id.as_str()).collect();
        // Sorted by name; the unpinned, plain-http, bad-id and empty ones
        // are gone.
        assert_eq!(ids, ["auggie", "codex-acp", "fast-agent", "goose", "mac-only"]);
        let codex = &agents[1];
        assert_eq!(codex.name, "Codex CLI");
        assert_eq!(codex.npx.as_ref().unwrap().spec, "@zed-industries/codex-acp@0.4.1");
        assert_eq!(codex.authors, ["OpenAI", "Zed Industries"]);
        assert_eq!(codex.license.as_deref(), Some("Apache-2.0"));
        assert_eq!(codex.icon.as_deref(), Some("https://cdn.agentclientprotocol.com/registry/v1/latest/codex-acp.svg"));
        assert_eq!(codex.binary.len(), 2);
        let goose = agents.iter().find(|a| a.id == "goose").unwrap();
        assert_eq!(goose.binary[0].1.name(), "goose");
        assert!(goose.website.is_none(), "a plain-http address is dropped, not the agent");
        assert!(parse("{\"agents\": 3}").is_err());
        assert!(parse("not json").is_err());
    }

    #[test]
    fn packages_must_pin_an_exact_version() {
        assert!(is_exact_package("@scope/agent@1.2.3", false));
        assert!(is_exact_package("agent@v1.2.3-beta.1", false));
        assert!(!is_exact_package("agent@latest", false));
        assert!(!is_exact_package("agent@^1.2.3", false));
        assert!(!is_exact_package("agent", false));
        assert!(!is_exact_package("@scope@1.2.3", false));
        assert!(is_exact_package("fast-agent-acp==0.9.30", true));
        assert!(is_exact_package("minion-code@0.1.44", true));
        assert!(!is_exact_package("fast-agent-acp>=0.9", true));
    }

    #[test]
    fn an_installed_program_wins_then_npx_then_uvx() {
        let agents = parse(INDEX).unwrap();
        let codex = agents.iter().find(|a| a.id == "codex-acp").unwrap();
        let launch = resolve(codex, &host(&["npx", "codex-acp"])).unwrap();
        assert_eq!((launch.runner, launch.binary.as_str()), (RegistryRunner::Binary, "codex-acp"));
        let launch = resolve(codex, &host(&["npx"])).unwrap();
        assert_eq!(launch.runner, RegistryRunner::Npx);
        assert_eq!(launch.args, ["-y", "@zed-industries/codex-acp@0.4.1"]);
        assert_eq!(launch.env, [EnvVar::new("CODEX_ACP_LOG", "warn")]);
        let fast = agents.iter().find(|a| a.id == "fast-agent").unwrap();
        let launch = resolve(fast, &host(&["uvx"])).unwrap();
        assert_eq!((launch.binary.as_str(), launch.args.as_slice()), ("uvx", ["fast-agent-acp==0.3.17".to_owned(), "serve".to_owned()].as_slice()));
        assert!(resolve(fast, &host(&[])).unwrap_err().contains("uv"));
        assert!(resolve(codex, &host(&[])).unwrap_err().contains("Node.js"));
        let goose = agents.iter().find(|a| a.id == "goose").unwrap();
        assert!(resolve(goose, &host(&["npx"])).unwrap_err().contains("Install goose first"));
        let mac = agents.iter().find(|a| a.id == "mac-only").unwrap();
        assert!(resolve(mac, &host(&["npx", "uvx"])).unwrap_err().contains("no build"));
        let windows_arm = Host { target: Some("windows-aarch64".into()), ..host(&["codex-acp"]) };
        assert_eq!(resolve(codex, &windows_arm).unwrap().runner, RegistryRunner::Binary, "x86_64 builds run on Windows on ARM");
    }

    #[test]
    fn instance_ids_are_slugs_and_unique() {
        assert_eq!(instance_id("codex-acp", |_| false), "codex-acp");
        assert_eq!(instance_id("ai.agent", |_| false), "ai-agent");
        assert_eq!(instance_id("2b", |_| false), "acp-2b");
        assert_eq!(instance_id("gemini", |id| matches!(id, "gemini" | "gemini-2")), "gemini-3");
        assert!(is_instance_id(&instance_id(&"x".repeat(128), |_| false)));
    }

    #[test]
    fn repinning_replaces_only_the_package() {
        let args: Vec<String> = ["-y", "pkg@1.0.0", "--acp"].map(String::from).to_vec();
        assert_eq!(repin(&args, "pkg@1.0.0", "pkg@1.1.0").unwrap(), ["-y", "pkg@1.1.0", "--acp"]);
        assert!(repin(&args, "pkg@0.9.0", "pkg@1.1.0").is_none());
    }
}
