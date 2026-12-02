//! What Orbit knows about models beyond what an agent lists: other names a
//! model goes by (aliases), when it was released (a "New" badge for two
//! weeks), and whether it is an older one kept for those who still use it
//! (behind "Show more" in the picker), plus the speed a config runs at.
//!
//! Agents list their models at runtime and the list wins: this table only
//! adds facts to a model an agent lists, and maps an alias to it. A saved
//! slug and a listed one are the same model when either names the other or
//! both name the same canonical slug, so a thread saved with `opus` keeps
//! its model when the agent starts listing `claude-opus-5-5`, and the
//! other way round.

use crate::model::{ModelInfo, OptionKind, OptionSetting, ProviderKind, ThreadConfig};

/// One model the table knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownModel {
    /// The canonical slug.
    pub slug: &'static str,
    /// Other slugs for the same model (short names, dotted versions, old
    /// names that now mean it).
    pub aliases: &'static [&'static str],
    /// The public release day (year, month, day), when known.
    pub released: Option<(i32, u32, u32)>,
    /// Older: listed after "Show more".
    pub legacy: bool,
}

const fn current(slug: &'static str, aliases: &'static [&'static str]) -> KnownModel {
    KnownModel { slug, aliases, released: None, legacy: false }
}

const fn released(slug: &'static str, aliases: &'static [&'static str], day: (i32, u32, u32)) -> KnownModel {
    KnownModel { slug, aliases, released: Some(day), legacy: false }
}

const fn legacy(slug: &'static str, aliases: &'static [&'static str]) -> KnownModel {
    KnownModel { slug, aliases, released: None, legacy: true }
}

const CLAUDE: &[KnownModel] = &[
    current("claude-opus-5-5", &["opus", "opus-5.5", "claude-opus-5.5"]),
    current("claude-sonnet-5-5", &["sonnet", "sonnet-5.5", "claude-sonnet-5.5"]),
    current("claude-fable-5-2", &["fable", "fable-5.2", "claude-fable-5.2"]),
    released("claude-haiku-5-5", &["haiku", "haiku-5.5", "claude-haiku-5.5"], (2026, 10, 7)),
    legacy("claude-fable-5-1", &["fable-5.1", "claude-fable-5.1"]),
    legacy("claude-fable-5", &[]),
    legacy("claude-opus-5", &["opus-5", "claude-opus-5.0", "claude-opus-5-0"]),
    legacy("claude-opus-4-8", &["opus-4.8", "claude-opus-4.8"]),
    legacy("claude-opus-4-7", &["opus-4.7", "claude-opus-4.7"]),
    legacy("claude-opus-4-6", &["opus-4.6", "claude-opus-4.6", "claude-opus-4-6-20251117"]),
    legacy("claude-opus-4-5", &[]),
    legacy("claude-sonnet-5", &["sonnet-5", "claude-sonnet-5.0", "claude-sonnet-5-0"]),
    legacy("claude-sonnet-4-6", &["sonnet-4.6", "claude-sonnet-4.6", "claude-sonnet-4-6-20251117"]),
    legacy("claude-haiku-4-5", &["haiku-4.5", "claude-haiku-4.5", "claude-haiku-4-5-20251001"]),
];

const CODEX: &[KnownModel] = &[
    current("gpt-6.1-sol", &[]),
    current("gpt-6-astra", &[]),
    current("gpt-6-luna", &[]),
    legacy("gpt-6-sol", &[]),
    legacy("gpt-5.6-sol", &[]),
    legacy("gpt-5.6-terra", &[]),
    legacy("gpt-5.6-luna", &[]),
    legacy("gpt-5.5", &[]),
    legacy("gpt-5.4", &["5.4", "gpt-5-codex"]),
    legacy("gpt-5.4-mini", &[]),
    legacy("gpt-5.3-codex", &["5.3", "gpt-5.3"]),
    legacy("gpt-5.3-codex-spark", &["5.3-spark", "gpt-5.3-spark"]),
];

/// ACP agents (Gemini through Antigravity, Cursor) report their own ids.
const ACP: &[KnownModel] = &[
    released("gemini-4-carbon", &[], (2026, 11, 10)),
    current("gemini-4-argon", &[]),
    current("gemini-3.8-flash", &[]),
    legacy("gemini-3.7-flash-high", &[]),
    legacy("gemini-3.7-flash-medium", &[]),
    legacy("gemini-3.7-flash-low", &[]),
    legacy("gemini-3.6-flash-high", &[]),
    legacy("gemini-3.6-flash-medium", &[]),
    legacy("gemini-3.6-flash-low", &[]),
    legacy("gemini-pro-agent", &[]),
    current("composer-2", &["composer"]),
    legacy("composer-1.5", &["composer-1"]),
];

/// The table for one runtime.
pub fn known_models(kind: ProviderKind) -> &'static [KnownModel] {
    match kind {
        ProviderKind::Claude => CLAUDE,
        ProviderKind::Codex => CODEX,
        ProviderKind::Acp => ACP,
        ProviderKind::OpenCode | ProviderKind::Pi => &[],
    }
}

/// What the table knows about `slug` (canonical or an alias). A context
/// suffix such as `[1m]` is ignored.
pub fn known_model(kind: ProviderKind, slug: &str) -> Option<&'static KnownModel> {
    let slug = base_slug(slug);
    if slug.is_empty() {
        return None;
    }
    known_models(kind).iter().find(|m| m.slug.eq_ignore_ascii_case(slug) || m.aliases.iter().any(|a| a.eq_ignore_ascii_case(slug)))
}

/// `slug` without a bracketed suffix (`opus[1m]` → `opus`).
fn base_slug(slug: &str) -> &str {
    slug.trim().split('[').next().unwrap_or("").trim()
}

/// The canonical slug `slug` stands for; `slug` itself when the table
/// doesn't know it.
pub fn canonical_model(kind: ProviderKind, slug: &str) -> &str {
    match known_model(kind, slug) {
        Some(known) if base_slug(slug) == slug.trim() => known.slug,
        _ => slug,
    }
}

/// Whether two slugs name the same model of `kind`.
pub fn same_model(kind: ProviderKind, a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (sa, sb) = (suffix(a), suffix(b));
    if sa != sb {
        return false;
    }
    matches!((known_model(kind, a), known_model(kind, b)), (Some(x), Some(y)) if x.slug == y.slug)
}

fn suffix(slug: &str) -> &str {
    slug.find('[').map_or("", |at| &slug[at..])
}

/// The listed model `slug` names: the one with that slug, else one the
/// same model by an alias. `None` when the agent lists no such model.
pub fn resolve_model<'a>(kind: ProviderKind, slug: &str, models: &'a [ModelInfo]) -> Option<&'a ModelInfo> {
    models.iter().find(|m| m.slug == slug).or_else(|| models.iter().find(|m| same_model(kind, slug, &m.slug)))
}

/// How long a model counts as new after its release.
pub const NEW_FOR_DAYS: i64 = 14;

/// Whether `slug` was released within [`NEW_FOR_DAYS`] of `now_ms` (Unix
/// ms). Release days in the future (a clock that is behind) don't count.
pub fn model_is_new(kind: ProviderKind, slug: &str, now_ms: u64) -> bool {
    let Some((y, m, d)) = known_model(kind, slug).and_then(|k| k.released) else { return false };
    let today = (now_ms / 86_400_000) as i64;
    let age = today - days_from_civil(y, m, d);
    (0..NEW_FOR_DAYS).contains(&age)
}

/// Whether `slug` is an older model, listed after "Show more".
pub fn model_is_legacy(kind: ProviderKind, slug: &str) -> bool {
    known_model(kind, slug).is_some_and(|k| k.legacy)
}

/// Days since 1970-01-01 of a proleptic Gregorian day.
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(if m <= 2 { y - 1 } else { y });
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// ── Speed ────────────────────────────────────────────────────────────────

/// A faster-than-standard speed a config runs at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Fast,
    Ultrafast,
}

impl Speed {
    pub fn label(self) -> &'static str {
        match self {
            Speed::Fast => "Fast",
            Speed::Ultrafast => "Ultrafast",
        }
    }
}

/// The speed `config` asks `model` for, when it is above standard: a
/// `fast` toggle that is on (Claude Code's fast mode), or a speed or
/// service tier choice called fast, priority or ultrafast (Codex's
/// `service_tier`). Options the model doesn't report don't count.
pub fn speed_of(config: &ThreadConfig, model: &ModelInfo) -> Option<Speed> {
    let mut out = None;
    for option in &model.options {
        let chosen = config.options.iter().find(|v| v.id == option.id).map(|v| v.value.clone()).unwrap_or_else(|| option.default_setting());
        let id = option.id.to_ascii_lowercase();
        let speed = match (&option.kind, chosen) {
            (OptionKind::Toggle { .. }, OptionSetting::Toggle(true)) if id == "fast" || id == "fast_mode" || id == "fastmode" => {
                Some(Speed::Fast)
            }
            (OptionKind::Select { choices }, OptionSetting::Choice(choice)) if id.contains("tier") || id.contains("speed") => {
                let label = choices.iter().find(|c| c.id == choice).map(|c| c.label.to_ascii_lowercase()).unwrap_or_default();
                let choice = choice.to_ascii_lowercase();
                if choice.contains("ultrafast") || label.contains("ultrafast") {
                    Some(Speed::Ultrafast)
                } else if ["fast", "priority"].iter().any(|w| choice.contains(w) || label.contains(w)) {
                    Some(Speed::Fast)
                } else {
                    None
                }
            }
            _ => None,
        };
        out = match (out, speed) {
            (Some(Speed::Ultrafast), _) | (_, None) => out,
            _ => speed,
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{OptionChoice, OptionDescriptor, OptionValue};

    fn model(slug: &str) -> ModelInfo {
        ModelInfo { slug: slug.into(), name: slug.into(), description: None, context_window: 0, is_default: false, options: vec![] }
    }

    #[test]
    fn aliases_name_the_same_model_both_ways() {
        assert_eq!(canonical_model(ProviderKind::Claude, "opus"), "claude-opus-5-5");
        assert_eq!(canonical_model(ProviderKind::Claude, "Opus-5.5"), "claude-opus-5-5");
        assert_eq!(canonical_model(ProviderKind::Codex, "gpt-5-codex"), "gpt-5.4");
        assert_eq!(canonical_model(ProviderKind::Codex, "unknown-model"), "unknown-model");
        assert_eq!(canonical_model(ProviderKind::Claude, "opus[1m]"), "opus[1m]", "a suffixed slug stays as written");
        // Aliases are per runtime: Codex has no `opus`.
        assert_eq!(canonical_model(ProviderKind::Codex, "opus"), "opus");

        let listed = [model("default"), model("opus"), model("opus[1m]"), model("claude-haiku-5-5")];
        let found = |slug: &str| resolve_model(ProviderKind::Claude, slug, &listed).map(|m| m.slug.as_str());
        assert_eq!(found("opus"), Some("opus"), "an exact slug wins");
        assert_eq!(found("claude-opus-5-5"), Some("opus"), "saved canonical, listed alias");
        assert_eq!(found("haiku"), Some("claude-haiku-5-5"), "saved alias, listed canonical");
        assert_eq!(found("claude-opus-5.5[1m]"), Some("opus[1m]"), "suffixes must match");
        assert_eq!(found("claude-opus-4-6"), None, "a model the agent no longer lists");
        assert!(!same_model(ProviderKind::Claude, "opus", "opus[1m]"));
    }

    #[test]
    fn a_model_is_new_for_two_weeks_after_its_release() {
        let day = |y, m, d| (days_from_civil(y, m, d) as u64) * 86_400_000 + 3_600_000;
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 12, 2), 20_789);
        assert!(model_is_new(ProviderKind::Acp, "gemini-4-carbon", day(2026, 11, 10)));
        assert!(model_is_new(ProviderKind::Acp, "gemini-4-carbon", day(2026, 11, 23)));
        assert!(!model_is_new(ProviderKind::Acp, "gemini-4-carbon", day(2026, 11, 24)));
        assert!(!model_is_new(ProviderKind::Acp, "gemini-4-carbon", day(2026, 11, 9)), "not before its release");
        assert!(!model_is_new(ProviderKind::Claude, "opus", day(2026, 11, 10)), "no release day, no badge");
        assert!(model_is_legacy(ProviderKind::Claude, "opus-4.6") && !model_is_legacy(ProviderKind::Claude, "opus"));
    }

    #[test]
    fn speed_comes_from_the_fast_toggle_or_the_service_tier() {
        let mut claude = model("opus");
        claude.options.push(OptionDescriptor {
            id: "fast".into(),
            label: "Fast mode".into(),
            description: None,
            kind: OptionKind::Toggle { default: false },
        });
        let mut config = ThreadConfig::default();
        assert_eq!(speed_of(&config, &claude), None);
        config.options.push(OptionValue { id: "fast".into(), value: OptionSetting::Toggle(true) });
        assert_eq!(speed_of(&config, &claude), Some(Speed::Fast));

        let choice = |id: &str, label: &str| OptionChoice { id: id.into(), label: label.into(), description: None, is_default: id == "default" };
        let mut codex = model("gpt-6-astra");
        codex.options.push(OptionDescriptor {
            id: "service_tier".into(),
            label: "Speed".into(),
            description: None,
            kind: OptionKind::Select { choices: vec![choice("default", "Standard"), choice("priority", "Fast"), choice("ultra", "Ultrafast")] },
        });
        let mut config = ThreadConfig::default();
        assert_eq!(speed_of(&config, &codex), None, "standard is no badge");
        config.options = vec![OptionValue { id: "service_tier".into(), value: OptionSetting::Choice("priority".into()) }];
        assert_eq!(speed_of(&config, &codex), Some(Speed::Fast));
        config.options = vec![OptionValue { id: "service_tier".into(), value: OptionSetting::Choice("ultra".into()) }];
        assert_eq!(speed_of(&config, &codex), Some(Speed::Ultrafast));
        // A value for an option the model doesn't report counts for nothing.
        assert_eq!(speed_of(&config, &claude), None);
    }
}
