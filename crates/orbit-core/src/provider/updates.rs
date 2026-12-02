//! Where each agent CLI's releases come from, how to read the latest one,
//! and the updater "Update now" runs.
//!
//! Most agent CLIs are npm packages, so the npm registry's `latest` tag is
//! the newest release whatever the install method. Updating uses the CLI's
//! own updater when it has one (`claude update`, `opencode upgrade`), else
//! the package manager that installed it, guessed from where the program
//! lives (Homebrew, Bun, pnpm, Volta, else npm). The command is always run
//! in a terminal the user watches, never in the background.

use std::path::Path;

use orbit_proto::*;

/// An agent CLI Orbit knows how to check and update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known {
    /// Its npm package.
    pub package: &'static str,
    /// Its Homebrew formula, when it has one.
    pub formula: Option<&'static str>,
    /// Its own updater's arguments (`["update"]`), when it has one.
    pub own_updater: Option<&'static [&'static str]>,
}

const CLAUDE: Known = Known { package: "@anthropic-ai/claude-code", formula: None, own_updater: Some(&["update"]) };
const CODEX: Known = Known { package: "@openai/codex", formula: Some("codex"), own_updater: None };
const OPENCODE: Known = Known { package: "opencode-ai", formula: None, own_updater: Some(&["upgrade"]) };
const PI: Known = Known { package: "@mariozechner/pi-coding-agent", formula: None, own_updater: None };
const GEMINI: Known = Known { package: "@google/gemini-cli", formula: Some("gemini-cli"), own_updater: None };
const QWEN: Known = Known { package: "@qwen-code/qwen-code", formula: None, own_updater: None };

/// The CLI an instance runs, when Orbit knows it. `program` is the
/// resolved binary (the probe's), else the configured one.
pub fn known(kind: ProviderKind, program: &str) -> Option<Known> {
    match kind {
        ProviderKind::Claude => Some(CLAUDE),
        ProviderKind::Codex => Some(CODEX),
        ProviderKind::OpenCode => Some(OPENCODE),
        ProviderKind::Pi => Some(PI),
        ProviderKind::Acp => match file_stem(program) {
            "gemini" => Some(GEMINI),
            "qwen" => Some(QWEN),
            _ => None,
        },
    }
}

fn file_stem(program: &str) -> &str {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    name.split('.').next().unwrap_or(name)
}

/// The command that updates `known`, installed at `program` (an absolute
/// path when the probe found it).
pub fn updater(known: Known, program: &str) -> String {
    if let Some(args) = known.own_updater {
        let mut parts = vec![quote(program)];
        parts.extend(args.iter().map(|a| (*a).to_owned()));
        return parts.join(" ");
    }
    let path = program.replace('\\', "/").to_lowercase();
    let latest = format!("{}@latest", known.package);
    if let Some(formula) = known.formula
        && (path.contains("/homebrew/") || path.contains("/cellar/") || path.contains("/linuxbrew/"))
    {
        return format!("brew upgrade {formula}");
    }
    if path.contains("/.bun/") {
        format!("bun add -g {latest}")
    } else if path.contains("/pnpm/") {
        format!("pnpm add -g {latest}")
    } else if path.contains("/.volta/") {
        format!("volta install {latest}")
    } else {
        format!("npm install -g {latest}")
    }
}

/// `text` as one shell word, quoted only when it needs it.
pub(crate) fn quote(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '\\' | '.' | '_' | '-' | ':' | '~')) {
        return text.to_owned();
    }
    if cfg!(windows) { format!("\"{text}\"") } else { format!("'{}'", text.replace('\'', r"'\''")) }
}

/// The npm registry address of `package`'s latest release.
pub fn npm_latest_url(package: &str) -> String {
    format!("https://registry.npmjs.org/{}/latest", package.replace('/', "%2F"))
}

/// The version in an npm registry answer for `/<package>/latest`.
pub fn parse_npm_latest(json: &str) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Latest {
        version: String,
    }
    let latest: Latest = sonic_rs::from_str(json).map_err(|e| format!("The npm registry’s answer is unreadable: {e}"))?;
    let version = latest.version.trim();
    if version.is_empty() || version.len() > 64 || !version.starts_with(|c: char| c.is_ascii_digit()) {
        return Err(format!("The npm registry answered an odd version “{version}”."));
    }
    Ok(version.to_owned())
}

/// How long a successful check is trusted.
pub const CHECK_EVERY_MS: u64 = 6 * 60 * 60 * 1000;
const RETRY_FIRST_MS: u64 = 15 * 60 * 1000;
const RETRY_MAX_MS: u64 = 24 * 60 * 60 * 1000;

/// When to try again after `failures` failed checks in a row.
pub fn retry_after_ms(failures: u32) -> u64 {
    RETRY_FIRST_MS.saturating_mul(1 << failures.saturating_sub(1).min(10)).min(RETRY_MAX_MS)
}

/// Whether `path` names a program inside a package runner's cache (an npx
/// or uvx run), which has no updater of its own.
pub fn is_runner(program: &str) -> bool {
    matches!(file_stem(program), "npx" | "uvx" | "bunx" | "pnpx")
}

/// The program `binary` resolves to, for guessing how it was installed.
pub fn resolved(binary: Option<&str>, configured: &str) -> String {
    binary.filter(|b| Path::new(b).is_absolute()).unwrap_or(configured).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_agents_and_their_updaters() {
        assert_eq!(known(ProviderKind::Claude, "").unwrap().package, "@anthropic-ai/claude-code");
        assert_eq!(updater(CLAUDE, "/home/u/.local/bin/claude"), "/home/u/.local/bin/claude update");
        let spaced = if cfg!(windows) { "\"/opt/My Tools/claude\" update" } else { "'/opt/My Tools/claude' update" };
        assert_eq!(updater(CLAUDE, "/opt/My Tools/claude"), spaced);
        assert_eq!(updater(OPENCODE, "opencode"), "opencode upgrade");
        assert_eq!(updater(CODEX, "/opt/homebrew/bin/codex"), "brew upgrade codex");
        assert_eq!(updater(CODEX, "/home/u/.bun/bin/codex"), "bun add -g @openai/codex@latest");
        assert_eq!(updater(CODEX, "/usr/lib/node_modules/.bin/codex"), "npm install -g @openai/codex@latest");
        assert_eq!(known(ProviderKind::Acp, "/usr/local/bin/gemini").unwrap(), GEMINI);
        assert_eq!(updater(GEMINI, "/home/linuxbrew/.linuxbrew/bin/gemini"), "brew upgrade gemini-cli");
        assert_eq!(known(ProviderKind::Acp, "C:\\npm\\qwen.cmd").unwrap(), QWEN);
        assert!(known(ProviderKind::Acp, "goose").is_none());
        assert!(is_runner("/usr/bin/npx") && is_runner("uvx") && !is_runner("claude"));
    }

    #[test]
    fn npm_answers_parse_and_scoped_names_are_escaped() {
        assert_eq!(npm_latest_url("@openai/codex"), "https://registry.npmjs.org/@openai%2Fcodex/latest");
        assert_eq!(npm_latest_url("opencode-ai"), "https://registry.npmjs.org/opencode-ai/latest");
        let answer = include_str!("../../tests/fixtures/npm/claude-code-latest.json");
        assert_eq!(parse_npm_latest(answer).unwrap(), "2.1.40");
        assert!(parse_npm_latest("{\"error\":\"Not found\"}").is_err());
        assert!(parse_npm_latest("{\"version\":\"latest\"}").is_err());
        assert!(parse_npm_latest("<html>").is_err());
    }

    #[test]
    fn failed_checks_back_off_up_to_a_day() {
        assert_eq!(retry_after_ms(1), 15 * 60 * 1000);
        assert_eq!(retry_after_ms(2), 30 * 60 * 1000);
        assert_eq!(retry_after_ms(3), 60 * 60 * 1000);
        assert_eq!(retry_after_ms(40), 24 * 60 * 60 * 1000);
    }
}
