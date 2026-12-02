//! Codex's Markdown directives:
//!
//! * `:codex-file-citation{path=… line_range_start=…}`: a file link.
//! * `:codex-followup[Label]{prompt="…"}`: a suggested next message.
//! * `::artifact-template{artifact_kind=… display_name=… skill_name=…
//!   skill_directory=…}`: a template card with "Use template".
//!
//! Anything malformed stays the text it was written as.

use std::collections::HashMap;

/// Reads `{a="x y" b=1 c}` attributes, from just after `{`; returns them
/// and the byte length read through the closing `}`.
pub fn attributes(text: &str) -> Option<(HashMap<String, String>, usize)> {
    let mut out = HashMap::new();
    let mut i = 0;
    let b = text.as_bytes();
    loop {
        while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
            i += 1;
        }
        if i >= b.len() || b[i] == b'\n' {
            return None;
        }
        if b[i] == b'}' {
            return Some((out, i + 1));
        }
        let start = i;
        while i < b.len() && !matches!(b[i], b'=' | b' ' | b'}' | b'\t' | b'\n') {
            i += 1;
        }
        let key = text[start..i].to_owned();
        if key.is_empty() {
            return None;
        }
        if i < b.len() && b[i] == b'=' {
            i += 1;
            let value = if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let end = text[i + 1..].find(q as char)? + i + 1;
                let v = text[i + 1..end].to_owned();
                i = end + 1;
                v
            } else {
                let s = i;
                while i < b.len() && !matches!(b[i], b' ' | b'}' | b'\t' | b'\n') {
                    i += 1;
                }
                text[s..i].to_owned()
            };
            out.insert(key, value);
        } else {
            out.insert(key, String::new());
        }
    }
}

/// A Codex file citation as a Markdown link: `[a.ts](<src/a.ts#L12>)`.
pub fn citation_link(attrs: &HashMap<String, String>) -> Option<String> {
    let path = attrs.get("path").map(|p| p.trim()).filter(|p| !p.is_empty())?;
    let line = attrs.get("line_range_start").and_then(|l| l.trim().parse::<u32>().ok()).filter(|l| *l > 0);
    let end = attrs.get("line_range_end").and_then(|l| l.trim().parse::<u32>().ok()).filter(|e| line.is_some_and(|l| *e > l));
    let decoded = path.strip_prefix("file://").unwrap_or(path);
    let name = crate::paths::basename(decoded);
    let dest = match (line, end) {
        (Some(l), Some(e)) => format!("{path}#L{l}-L{e}"),
        (Some(l), None) => format!("{path}#L{l}"),
        _ => path.to_owned(),
    };
    Some(format!("[{}](<{}>)", escape_label(name), dest.replace(['<', '>'], "")))
}

/// Escapes Markdown punctuation in link text.
pub fn escape_label(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '[' | ']' | '*' | '_' | '`' | '~' | '<' | '&' | '|' | '$' | '^') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// What an artifact template makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateKind {
    Document,
    Presentation,
    Spreadsheet,
    Site,
    GoogleDocs,
    GoogleSlides,
    GoogleSheets,
    Image,
    Email,
    Slack,
}

impl TemplateKind {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "document" => Self::Document,
            "presentation" => Self::Presentation,
            "spreadsheet" => Self::Spreadsheet,
            "site" => Self::Site,
            "google-docs" => Self::GoogleDocs,
            "google-slides" => Self::GoogleSlides,
            "google-sheets" => Self::GoogleSheets,
            "image" => Self::Image,
            "email" => Self::Email,
            "slack" => Self::Slack,
            _ => return None,
        })
    }

    /// What the card says it is.
    pub fn label(self) -> &'static str {
        match self {
            Self::Document => "Document template",
            Self::Presentation => "Presentation template",
            Self::Spreadsheet => "Spreadsheet template",
            Self::Site => "Site template",
            Self::GoogleDocs => "Google Doc template",
            Self::GoogleSlides => "Google Slides template",
            Self::GoogleSheets => "Google Sheet template",
            Self::Image => "Image template",
            Self::Email => "Email template",
            Self::Slack => "Slack template",
        }
    }
}

/// A Codex artifact template the reply offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template {
    pub kind: TemplateKind,
    pub display_name: String,
    pub skill_name: String,
    pub skill_directory: String,
}

impl Template {
    /// Reads a template from its directive's attributes.
    pub fn from_attributes(attrs: &HashMap<String, String>) -> Option<Self> {
        let kind = TemplateKind::parse(attrs.get("artifact_kind")?)?;
        let display_name = attrs.get("display_name")?.trim().to_owned();
        let skill_name = attrs.get("skill_name")?.to_owned();
        let skill_directory = attrs.get("skill_directory")?.to_owned();
        let absolute = (skill_directory.starts_with('/') && !skill_directory.starts_with("//")) || crate::paths::is_windows_absolute(&skill_directory);
        if display_name.is_empty() || !skill_name.starts_with("artifact-template-") || !absolute {
            return None;
        }
        if let Some(g) = attrs.get("gallery_kind")
            && !matches!(g.as_str(), "imagegen" | "product-design")
        {
            return None;
        }
        Some(Self { kind, display_name, skill_name, skill_directory })
    }

    /// Reads the body of an `orbit-artifact` block ([`crate::prepare`] wrote it).
    pub fn decode(body: &str) -> Option<Self> {
        let (attrs, _) = attributes(body.trim().strip_prefix('{')?)?;
        Self::from_attributes(&attrs)
    }

    /// The draft "Use template" puts in the composer.
    pub fn use_prompt(&self) -> String {
        let skill = format!("${}", self.skill_name);
        match self.kind {
            TemplateKind::Document => format!("Create a document using this {skill} about…"),
            TemplateKind::Presentation => format!("Create a presentation using the {skill} template about…"),
            TemplateKind::Spreadsheet => format!("Create a spreadsheet using this {skill} about…"),
            TemplateKind::Site => format!("Create a Site using this {skill} about…"),
            TemplateKind::GoogleDocs => format!("Create a Google Doc using this {skill} about…"),
            TemplateKind::GoogleSlides => format!("Create a Google Slides presentation using this {skill} about…"),
            TemplateKind::GoogleSheets => format!("Create a Google Sheet using this {skill} about…"),
            TemplateKind::Image => format!("Create an image using this {skill} of…"),
            TemplateKind::Email => format!("Draft an email using this {skill} about…"),
            TemplateKind::Slack => format!("Draft a Slack message using this {skill} about…"),
        }
    }
}

/// An inline directive at the start of `text` (which starts with `:`):
/// what to write instead and how many bytes it replaces.
pub fn inline(text: &str) -> Option<(String, usize)> {
    if let Some(rest) = text.strip_prefix(":codex-file-citation") {
        let (label_len, rest) = match rest.strip_prefix('[') {
            Some(r) => {
                let end = r.find(']')?;
                (end + 2, &r[end + 1..])
            }
            None => (0, rest),
        };
        let rest = rest.strip_prefix('{')?;
        let (attrs, used) = attributes(rest)?;
        let link = citation_link(&attrs)?;
        return Some((link, ":codex-file-citation".len() + label_len + 1 + used));
    }
    if let Some(rest) = text.strip_prefix(":codex-followup[") {
        let end = rest.find(']')?;
        let label = &rest[..end];
        let after = rest[end + 1..].strip_prefix('{')?;
        let (attrs, used) = attributes(after)?;
        let prompt = attrs.get("prompt").map(|p| p.trim()).filter(|p| !p.is_empty())?;
        if label.trim().is_empty() {
            return None;
        }
        let link = format!("[{}](<orbit:followup?{}>)", label.trim(), encode(prompt));
        return Some((link, ":codex-followup[".len() + end + 1 + 1 + used));
    }
    None
}

/// Percent-encodes what can't sit in an angle-bracket link destination.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/' | b',' | b':' | b'!' | b'\'' | b'(' | b')' | b'*') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decodes [`encode`].
pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The prompt of a follow-up link (`orbit:followup?…`).
pub fn followup_prompt(url: &str) -> Option<String> {
    url.strip_prefix("orbit:followup?").map(decode)
}

/// A reply with its directives written as Markdown, for copying: citations
/// become links, follow-ups their label, templates their name and kind.
pub fn for_copy(text: &str) -> String {
    if !text.contains(":codex-") && !text.contains("::artifact-template") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("::artifact-template{")
            && let Some((attrs, _)) = attributes(rest)
            && let Some(t) = Template::from_attributes(&attrs)
        {
            out.push_str(&format!("{} ({})", t.display_name, t.kind.label()));
            out.push_str(&line[line.trim_end().len()..]);
            continue;
        }
        let mut i = 0;
        while i < line.len() {
            if line[i..].starts_with(":codex-")
                && let Some((md, used)) = inline(&line[i..])
            {
                if let Some(label) = md.strip_prefix('[').filter(|_| line[i..].starts_with(":codex-followup")) {
                    out.push_str(&label[..label.find("](").unwrap_or(0)]);
                } else {
                    out.push_str(&md);
                }
                i += used;
                continue;
            }
            let c = line[i..].chars().next().unwrap_or(' ');
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations_become_file_links() {
        let (md, used) = inline(":codex-file-citation{path=\"src/a b.ts\" line_range_start=12 line_range_end=20} rest").unwrap();
        assert_eq!(md, "[a b.ts](<src/a b.ts#L12-L20>)");
        assert_eq!(used, ":codex-file-citation{path=\"src/a b.ts\" line_range_start=12 line_range_end=20}".len());
        assert_eq!(inline(":codex-file-citation{line_range_start=1}"), None, "no path stays text");
    }

    #[test]
    fn followups_carry_their_prompt() {
        let (md, _) = inline(":codex-followup[Run the tests]{prompt=\"Run cargo test & fix\"}").unwrap();
        assert_eq!(md, "[Run the tests](<orbit:followup?Run%20cargo%20test%20%26%20fix>)");
        assert_eq!(followup_prompt("orbit:followup?Run%20cargo%20test%20%26%20fix").as_deref(), Some("Run cargo test & fix"));
    }

    #[test]
    fn templates_need_a_kind_a_skill_and_an_absolute_folder() {
        let body = "{artifact_kind=presentation display_name=\"Quarterly deck\" skill_name=artifact-template-deck skill_directory=/skills/deck}";
        let t = Template::decode(body).unwrap();
        assert_eq!(t.kind.label(), "Presentation template");
        assert_eq!(t.use_prompt(), "Create a presentation using the $artifact-template-deck template about…");
        assert!(Template::decode("{artifact_kind=presentation display_name=x skill_name=deck skill_directory=/s}").is_none());
        assert!(Template::decode("{artifact_kind=movie display_name=x skill_name=artifact-template-x skill_directory=/s}").is_none());
    }

    #[test]
    fn copies_write_directives_as_markdown() {
        let text = "See :codex-file-citation{path=a.rs line_range_start=3} and :codex-followup[Next]{prompt=\"go\"}.\n::artifact-template{artifact_kind=email display_name=Hi skill_name=artifact-template-hi skill_directory=/s}\n";
        assert_eq!(for_copy(text), "See [a.rs](<a.rs#L3>) and Next.\nHi (Email template)\n");
    }
}
