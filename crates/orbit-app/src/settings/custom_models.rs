//! The text form of an agent's custom models in Settings › Agents: one
//! model per line,
//!
//! ```text
//! model-id
//! model-id | Display name
//! model-id | Display name | effort=low/medium*/high fast context=200k
//! ```
//!
//! The third part says what can be set for the model, as the agent's own
//! models describe theirs: `effort=…` (or any `option=a/b/c`) is a choice,
//! its default marked `*` (else the first); `fast` is Fast mode and
//! `thinking` the thinking switch (on unless set off); `context=200k` is
//! its context window. A line with the id alone keeps what was known of
//! the model.

use orbit_proto::*;

/// The models in `text`, keeping what `current` knows of a model given by
/// its id alone.
pub(super) fn parse_models(text: &str, current: &[CustomModel]) -> Vec<CustomModel> {
    text.lines().map(str::trim).filter(|line| !line.is_empty()).map(|line| parse_line(line, current)).collect()
}

fn parse_line(line: &str, current: &[CustomModel]) -> CustomModel {
    let mut parts = line.split('|').map(str::trim);
    let slug = parts.next().unwrap_or_default().to_owned();
    let (name, caps) = (parts.next(), parts.next());
    if name.is_none() {
        return current.iter().find(|m| m.slug == slug).cloned().unwrap_or_else(|| CustomModel { slug, ..Default::default() });
    }
    let mut model = CustomModel { slug, name: name.unwrap_or_default().to_owned(), ..Default::default() };
    for token in caps.unwrap_or_default().split([' ', ',']).map(str::trim).filter(|t| !t.is_empty()) {
        match token.split_once('=') {
            Some(("context" | "ctx", size)) => model.context_window = parse_tokens(size).unwrap_or(0),
            Some((id, choices)) => model.options.push(select(id, choices)),
            None if token == "fast" => model.options.push(toggle("fast", "Fast mode", false)),
            None if token == "thinking" => model.options.push(toggle("thinking", "Thinking", true)),
            None => model.options.push(toggle(token, &humanize_id(token), false)),
        }
    }
    model
}

fn toggle(id: &str, label: &str, default: bool) -> OptionDescriptor {
    OptionDescriptor { id: id.to_owned(), label: label.to_owned(), description: None, kind: OptionKind::Toggle { default } }
}

fn select(id: &str, choices: &str) -> OptionDescriptor {
    let mut out: Vec<OptionChoice> = choices
        .split('/')
        .map(str::trim)
        .filter(|c| !c.trim_end_matches('*').is_empty())
        .map(|c| OptionChoice {
            id: c.trim_end_matches('*').to_owned(),
            label: humanize_id(c.trim_end_matches('*')),
            description: None,
            is_default: c.ends_with('*'),
        })
        .collect();
    if !out.iter().any(|c| c.is_default)
        && let Some(first) = out.first_mut()
    {
        first.is_default = true;
    }
    OptionDescriptor { id: id.to_owned(), label: humanize_id(id), description: None, kind: OptionKind::Select { choices: out } }
}

/// `200k`, `1m`, `128000` as a number of tokens.
fn parse_tokens(text: &str) -> Option<u64> {
    let text = text.trim().to_ascii_lowercase().replace('_', "");
    let (digits, scale) = match text.strip_suffix('k') {
        Some(d) => (d, 1_000),
        None => match text.strip_suffix('m') {
            Some(d) => (d, 1_000_000),
            None => (text.as_str(), 1),
        },
    };
    digits.parse::<u64>().ok().map(|n| n * scale)
}

pub(super) fn format_models(models: &[CustomModel]) -> String {
    models.iter().map(format_line).collect::<Vec<_>>().join("\n")
}

fn format_line(model: &CustomModel) -> String {
    let mut caps: Vec<String> = model.options.iter().map(format_option).collect();
    if model.context_window > 0 {
        caps.push(format!("context={}", format_tokens(model.context_window)));
    }
    match (model.name.is_empty(), caps.is_empty()) {
        (true, true) => model.slug.clone(),
        (_, true) => format!("{} | {}", model.slug, model.name),
        (true, false) => format!("{} | | {}", model.slug, caps.join(" ")),
        (false, false) => format!("{} | {} | {}", model.slug, model.name, caps.join(" ")),
    }
}

fn format_option(option: &OptionDescriptor) -> String {
    match &option.kind {
        OptionKind::Toggle { .. } => option.id.clone(),
        OptionKind::Select { choices } => {
            let first_is_default = choices.first().is_some_and(|c| c.is_default);
            let list: Vec<String> =
                choices.iter().map(|c| if c.is_default && !first_is_default { format!("{}*", c.id) } else { c.id.clone() }).collect();
            format!("{}={}", option.id, list.join("/"))
        }
    }
}

fn format_tokens(n: u64) -> String {
    if n.is_multiple_of(1_000_000) {
        format!("{}m", n / 1_000_000)
    } else if n.is_multiple_of(1_000) {
        format!("{}k", n / 1_000)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::{CustomModel, OptionKind};

    use super::{format_models, parse_models};

    #[test]
    fn custom_models_are_one_id_per_line_and_keep_what_is_known() {
        let known = CustomModel { slug: "next".into(), name: "Next".into(), context_window: 1_000, options: vec![] };
        let models = parse_models(" next \n\n other\n", std::slice::from_ref(&known));
        assert_eq!(models, [known.clone(), CustomModel { slug: "other".into(), ..Default::default() }]);
        assert_eq!(format_models(&models), "next | Next | context=1k\nother");
        assert!(parse_models("  \n", &[]).is_empty());
    }

    #[test]
    fn a_line_can_name_the_model_and_what_can_be_set_for_it() {
        let models = parse_models("claude-next | Claude Next | effort=low/medium*/high fast context=200k", &[]);
        let m = &models[0];
        assert_eq!((m.slug.as_str(), m.name.as_str(), m.context_window), ("claude-next", "Claude Next", 200_000));
        assert_eq!(m.options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["effort", "fast"]);
        let OptionKind::Select { choices } = &m.options[0].kind else { panic!() };
        assert_eq!(choices.iter().map(|c| (c.id.as_str(), c.is_default)).collect::<Vec<_>>(), [("low", false), ("medium", true), ("high", false)]);
        assert_eq!(m.options[0].label, "Effort");
        assert_eq!(m.options[1].kind, OptionKind::Toggle { default: false });
        // It reads back as written.
        assert_eq!(format_models(&models), "claude-next | Claude Next | effort=low/medium*/high fast context=200k");
        // Without a mark the first choice is the default, and isn't marked.
        let plain = parse_models("m | | effort=low/high thinking", &[]);
        assert_eq!(format_models(&plain), "m | | effort=low/high thinking");
        assert_eq!(plain[0].options[1].kind, OptionKind::Toggle { default: true });
    }
}
