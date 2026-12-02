//! Settings › Agents › Claude Code › Compaction: how full the context gets
//! before Claude Code compacts it by itself.
//!
//! Claude Code reads the size from `CLAUDE_CODE_AUTO_COMPACT_WINDOW` (it
//! ranks above its own `autoCompactWindow` setting), so the value lives in
//! the agent's environment, where it reaches every session the agent
//! starts. The Environment editor doesn't list the variable; this field
//! owns it.

use orbit_proto::{EnvVar, Settings};

/// The variable Claude Code reads.
pub(super) const VAR: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
/// What Claude Code accepts.
const MIN: u64 = 100_000;
const MAX: u64 = 1_000_000;

/// Reads the field: empty is Claude Code's own default; otherwise a number
/// of tokens (`300000`, `300k`, `1m`, with `_` or `,` allowed) between
/// 100,000 and 1,000,000.
pub(super) fn parse_window(text: &str) -> Result<Option<u64>, String> {
    let text = text.trim().to_ascii_lowercase().replace(['_', ',', ' '], "");
    if text.is_empty() {
        return Ok(None);
    }
    let (digits, scale) = match (text.strip_suffix('k'), text.strip_suffix('m')) {
        (Some(d), _) => (d.to_owned(), 1_000),
        (_, Some(d)) => (d.to_owned(), 1_000_000),
        _ => (text.clone(), 1),
    };
    let tokens = digits.parse::<u64>().map_err(|_| format!("“{text}” isn’t a number of tokens."))? * scale;
    if !(MIN..=MAX).contains(&tokens) {
        return Err("Claude Code compacts after 100,000 to 1,000,000 tokens.".into());
    }
    Ok(Some(tokens))
}

/// The window set in `env`, as the field shows it.
pub(super) fn shown(env: &[EnvVar]) -> String {
    env.iter().find(|v| v.name == VAR).map(|v| v.value.clone()).unwrap_or_default()
}

/// `env` with the window set to `tokens` (or removed).
pub(super) fn with_window(mut env: Vec<EnvVar>, tokens: Option<u64>) -> Vec<EnvVar> {
    env.retain(|v| v.name != VAR);
    if let Some(tokens) = tokens {
        env.push(EnvVar::new(VAR, tokens.to_string()));
    }
    env
}

/// `env` without the variable this field owns (for the Environment
/// editor).
pub(super) fn without(env: Vec<EnvVar>) -> Vec<EnvVar> {
    env.into_iter().filter(|v| v.name != VAR).collect()
}

/// `edited` (from the Environment editor) with the window `previous` held.
pub(super) fn keep(previous: &[EnvVar], mut edited: Vec<EnvVar>) -> Vec<EnvVar> {
    if !edited.iter().any(|v| v.name == VAR) {
        edited.extend(previous.iter().filter(|v| v.name == VAR).cloned());
    }
    edited
}

/// The built-in Claude Code's window, from the settings.
pub(super) fn builtin(settings: &Settings) -> Vec<EnvVar> {
    settings.provider(orbit_proto::ProviderKind::Claude).env
}

#[cfg(test)]
mod tests {
    use orbit_proto::EnvVar;

    use super::{VAR, keep, parse_window, shown, with_window, without};

    #[test]
    fn the_window_reads_as_tokens_within_claude_codes_range() {
        assert_eq!(parse_window(""), Ok(None));
        assert_eq!(parse_window(" 300000 "), Ok(Some(300_000)));
        assert_eq!(parse_window("300k"), Ok(Some(300_000)));
        assert_eq!(parse_window("1M"), Ok(Some(1_000_000)));
        assert_eq!(parse_window("250,000"), Ok(Some(250_000)));
        assert!(parse_window("99k").unwrap_err().contains("100,000"));
        assert!(parse_window("2m").is_err());
        assert!(parse_window("lots").unwrap_err().contains("isn’t a number"));
    }

    #[test]
    fn the_field_owns_its_variable_and_the_environment_editor_keeps_it() {
        let env = vec![EnvVar::new("HTTPS_PROXY", "http://p")];
        let set = with_window(env.clone(), Some(300_000));
        assert_eq!(shown(&set), "300000");
        assert_eq!(without(set.clone()), env, "the Environment editor doesn't list it");
        // Editing the environment keeps the window.
        let edited = keep(&set, vec![EnvVar::new("NO_PROXY", "localhost")]);
        assert_eq!(edited, [EnvVar::new("NO_PROXY", "localhost"), EnvVar::new(VAR, "300000")]);
        assert!(with_window(set, None).iter().all(|v| v.name != VAR), "cleared: Claude Code's default");
    }
}
