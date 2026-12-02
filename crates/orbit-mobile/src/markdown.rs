//! Markdown for the timeline, parsed once in Rust so both apps draw the
//! same structure: [`parse_markdown`] turns a message into a flat list of
//! blocks (paragraphs, headings, list items with their depth and marker,
//! code with highlighted tokens, tables, math and diagrams), each with
//! styled spans. Swift builds an `AttributedString` and Kotlin an
//! `AnnotatedString` from the spans; neither parses Markdown itself.
//!
//! Math and Mermaid diagrams come through as their source ([`BlockKind::Math`],
//! [`BlockKind::Diagram`]): the apps show it in a card with a source toggle
//! until the desktop's Rust layout for them can be shared.
//!
//! The apps call it per visible row and keep the result, so a long thread
//! never parses rows the reader doesn't see.

use markdown::mdast::Node;

/// What a block is.
#[boltffi::data]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    /// `level` 1 to 6.
    Heading,
    /// A list item's text: `depth` (1 for the outer list), `marker`
    /// ("•", "3.") on its first block, `checked` for a task.
    ListItem,
    /// Fenced or indented code: `language`, `code`, `tokens`.
    Code,
    /// A display formula's TeX source in `code`.
    Math,
    /// A Mermaid diagram's source in `code` (`language` is "mermaid").
    Diagram,
    Rule,
    /// `rows`, the first being the header.
    Table,
}

/// A run of text with one style.
#[boltffi::data]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MdSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    /// Inline code.
    pub code: bool,
    pub strike: bool,
    /// Inline TeX (`$x^2$`), shown as code.
    pub math: bool,
    pub link: Option<String>,
}

#[boltffi::data]

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MdCell {
    pub spans: Vec<MdSpan>,
}

#[boltffi::data]

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MdTableRow {
    pub cells: Vec<MdCell>,
}

/// What a code token is, for its colour.
#[boltffi::data]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
    /// A capitalised name in a language that capitalises types.
    Type,
    /// A name followed by `(`.
    Function,
    /// A diff's added line.
    Added,
    /// A diff's removed line.
    Removed,
    /// A diff's hunk header (`@@ … @@`).
    Meta,
}

#[boltffi::data]

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeToken {
    pub text: String,
    pub kind: TokenKind,
}

#[boltffi::data]

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdBlock {
    pub kind: BlockKind,
    /// A heading's level.
    pub level: u8,
    /// List nesting (0 outside lists).
    pub depth: u8,
    /// Block-quote nesting (0 outside quotes).
    pub quote: u8,
    /// A list item's marker on its first block ("•", "1."); empty otherwise.
    pub marker: String,
    /// A task list item: done or not.
    pub checked: Option<bool>,
    pub spans: Vec<MdSpan>,
    pub language: String,
    /// Code, math or diagram source.
    pub code: String,
    /// `code` highlighted (code blocks only).
    pub tokens: Vec<CodeToken>,
    pub rows: Vec<MdTableRow>,
}

impl MdBlock {
    fn new(kind: BlockKind, ctx: &Ctx) -> Self {
        MdBlock {
            kind,
            level: 0,
            depth: ctx.depth,
            quote: ctx.quote,
            marker: String::new(),
            checked: None,
            spans: Vec::new(),
            language: String::new(),
            code: String::new(),
            tokens: Vec::new(),
            rows: Vec::new(),
        }
    }
}

/// Text longer than this is shown as one plain paragraph: parsing it would
/// cost more than it shows (the core clips rows well below this anyway).
const PARSE_LIMIT: usize = 256 * 1024;

/// Parses `text` (GitHub-flavoured Markdown with math) into blocks.
#[boltffi::export]
pub fn parse_markdown(text: String) -> Vec<MdBlock> {
    let plain = |text: &str| {
        let mut block = MdBlock::new(BlockKind::Paragraph, &Ctx::default());
        block.spans.push(MdSpan { text: text.to_owned(), ..Default::default() });
        vec![block]
    };
    if text.trim().is_empty() {
        return Vec::new();
    }
    if text.len() > PARSE_LIMIT {
        return plain(&text);
    }
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_flow = true;
    options.constructs.math_text = true;
    // Raw HTML stays text; nothing is interpreted.
    options.constructs.html_flow = false;
    options.constructs.html_text = false;
    let Ok(root) = markdown::to_mdast(&text, &options) else { return plain(&text) };
    let mut out = Vec::new();
    blocks(&root, &Ctx::default(), &mut out);
    out
}

#[derive(Default, Clone)]
struct Ctx {
    depth: u8,
    quote: u8,
    /// The marker the next block of a list item takes.
    marker: Option<(String, Option<bool>)>,
}

fn take_marker(ctx: &mut Ctx, block: &mut MdBlock) {
    if let Some((marker, checked)) = ctx.marker.take() {
        block.marker = marker;
        block.checked = checked;
    }
}

fn blocks(node: &Node, ctx: &Ctx, out: &mut Vec<MdBlock>) {
    let mut ctx = ctx.clone();
    match node {
        Node::Root(root) => children_blocks(&root.children, &mut ctx, out),
        Node::Paragraph(p) => {
            let kind = if ctx.depth > 0 { BlockKind::ListItem } else { BlockKind::Paragraph };
            let mut block = MdBlock::new(kind, &ctx);
            take_marker(&mut ctx, &mut block);
            block.spans = spans_of(&p.children);
            out.push(block);
        }
        Node::Heading(h) => {
            let mut block = MdBlock::new(BlockKind::Heading, &ctx);
            block.level = h.depth;
            block.spans = spans_of(&h.children);
            out.push(block);
        }
        Node::Blockquote(q) => {
            ctx.quote = ctx.quote.saturating_add(1);
            children_blocks(&q.children, &mut ctx, out);
        }
        Node::List(list) => {
            ctx.depth = ctx.depth.saturating_add(1);
            let mut number = list.start.unwrap_or(1);
            for child in &list.children {
                let Node::ListItem(item) = child else { continue };
                let marker = if list.ordered { format!("{number}.") } else { "•".to_owned() };
                number += 1;
                let mut item_ctx = Ctx { marker: Some((marker, item.checked)), ..ctx.clone() };
                let before = out.len();
                children_blocks(&item.children, &mut item_ctx, out);
                if out.len() == before {
                    // An empty item still shows its marker.
                    let mut block = MdBlock::new(BlockKind::ListItem, &item_ctx);
                    take_marker(&mut item_ctx, &mut block);
                    out.push(block);
                }
            }
        }
        Node::Code(code) => {
            let language = code.lang.clone().unwrap_or_default();
            let diagram = language.eq_ignore_ascii_case("mermaid");
            let mut block = MdBlock::new(if diagram { BlockKind::Diagram } else { BlockKind::Code }, &ctx);
            take_marker(&mut ctx, &mut block);
            if !diagram {
                block.tokens = highlight(code.value.clone(), language.clone());
            }
            block.language = language;
            block.code = code.value.clone();
            out.push(block);
        }
        Node::Math(math) => {
            let mut block = MdBlock::new(BlockKind::Math, &ctx);
            take_marker(&mut ctx, &mut block);
            block.code = math.value.clone();
            out.push(block);
        }
        Node::ThematicBreak(_) => out.push(MdBlock::new(BlockKind::Rule, &ctx)),
        Node::Table(table) => {
            let mut block = MdBlock::new(BlockKind::Table, &ctx);
            take_marker(&mut ctx, &mut block);
            for row in &table.children {
                let Node::TableRow(row) = row else { continue };
                let cells = row
                    .children
                    .iter()
                    .map(|cell| MdCell { spans: cell.children().map(|c| spans_of(c)).unwrap_or_default() })
                    .collect();
                block.rows.push(MdTableRow { cells });
            }
            out.push(block);
        }
        Node::Html(html) => {
            let mut block = MdBlock::new(BlockKind::Paragraph, &ctx);
            block.spans.push(MdSpan { text: html.value.clone(), ..Default::default() });
            out.push(block);
        }
        // Definitions, front matter and footnote definitions show nothing.
        Node::Definition(_) | Node::Toml(_) | Node::Yaml(_) | Node::FootnoteDefinition(_) => {}
        other => {
            // Anything else at block level: its inline content as a paragraph.
            let spans = spans_of(other.children().map(Vec::as_slice).unwrap_or_default());
            if !spans.is_empty() {
                let mut block = MdBlock::new(BlockKind::Paragraph, &ctx);
                block.spans = spans;
                out.push(block);
            }
        }
    }
}

fn children_blocks(children: &[Node], ctx: &mut Ctx, out: &mut Vec<MdBlock>) {
    for child in children {
        let before = out.len();
        blocks(child, ctx, out);
        if out.len() > before {
            // Only the item's first block carries the marker.
            ctx.marker = None;
        }
    }
}

#[derive(Default, Clone)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    link: Option<String>,
}

fn spans_of(children: &[Node]) -> Vec<MdSpan> {
    let mut out = Vec::new();
    for child in children {
        inline(child, &Style::default(), &mut out);
    }
    out
}

fn push(out: &mut Vec<MdSpan>, span: MdSpan) {
    if span.text.is_empty() {
        return;
    }
    // Merge with the previous span when the style is the same.
    if let Some(last) = out.last_mut()
        && last.bold == span.bold
        && last.italic == span.italic
        && last.code == span.code
        && last.strike == span.strike
        && last.math == span.math
        && last.link == span.link
    {
        last.text.push_str(&span.text);
        return;
    }
    out.push(span);
}

fn styled(text: &str, style: &Style) -> MdSpan {
    MdSpan {
        text: text.to_owned(),
        bold: style.bold,
        italic: style.italic,
        strike: style.strike,
        link: style.link.clone(),
        ..Default::default()
    }
}

fn inline(node: &Node, style: &Style, out: &mut Vec<MdSpan>) {
    let mut style = style.clone();
    match node {
        Node::Text(t) => push(out, styled(&t.value, &style)),
        Node::Strong(n) => {
            style.bold = true;
            n.children.iter().for_each(|c| inline(c, &style, out));
        }
        Node::Emphasis(n) => {
            style.italic = true;
            n.children.iter().for_each(|c| inline(c, &style, out));
        }
        Node::Delete(n) => {
            style.strike = true;
            n.children.iter().for_each(|c| inline(c, &style, out));
        }
        Node::Link(link) => {
            style.link = Some(link.url.clone());
            if link.children.is_empty() {
                push(out, styled(&link.url, &style));
            }
            link.children.iter().for_each(|c| inline(c, &style, out));
        }
        Node::InlineCode(code) => push(out, MdSpan { code: true, ..styled(&code.value, &style) }),
        Node::InlineMath(math) => push(out, MdSpan { math: true, ..styled(&math.value, &style) }),
        Node::Break(_) => push(out, styled("\n", &style)),
        Node::Image(image) => {
            // Images aren't loaded inline yet: their description, linked.
            style.link = Some(image.url.clone());
            let alt = if image.alt.is_empty() { "image" } else { &image.alt };
            push(out, styled(&format!("[{alt}]"), &style));
        }
        Node::Html(html) => push(out, styled(&html.value, &style)),
        Node::FootnoteReference(r) => push(out, styled(&format!("[{}]", r.identifier), &style)),
        other => {
            if let Some(children) = other.children() {
                children.iter().for_each(|c| inline(c, &style, out));
            } else {
                push(out, styled(&other.to_string(), &style));
            }
        }
    }
}

// ── Highlighting ─────────────────────────────────────────────────────────

/// How a language's source reads to the highlighter.
struct Lang {
    keywords: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    /// Capitalised names are types (C-like languages).
    types: bool,
    /// `'` starts a string (not Rust's lifetimes or char-only languages).
    single_quotes: bool,
}

const RUST: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl",
    "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait",
    "true", "type", "unsafe", "use", "where", "while",
];
const SWIFT: &[&str] = &[
    "actor", "as", "async", "await", "break", "case", "catch", "class", "continue", "default", "defer", "do", "else", "enum", "extension",
    "false", "fileprivate", "for", "func", "guard", "if", "import", "in", "init", "inout", "internal", "is", "let", "nil", "private",
    "protocol", "public", "return", "self", "Self", "static", "struct", "switch", "throw", "throws", "true", "try", "var", "where",
    "while",
];
const KOTLIN: &[&str] = &[
    "as", "break", "class", "continue", "data", "do", "else", "enum", "false", "for", "fun", "if", "import", "in", "interface", "is",
    "null", "object", "override", "package", "private", "public", "return", "sealed", "super", "this", "throw", "true", "try", "val",
    "var", "when", "while",
];
const JS: &[&str] = &[
    "async", "await", "break", "case", "catch", "class", "const", "continue", "default", "delete", "do", "else", "enum", "export",
    "extends", "false", "finally", "for", "from", "function", "if", "implements", "import", "in", "instanceof", "interface", "let",
    "new", "null", "of", "return", "static", "super", "switch", "this", "throw", "true", "try", "type", "typeof", "undefined", "var",
    "void", "while", "yield",
];
const PYTHON: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "False", "finally",
    "for", "from", "global", "if", "import", "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True",
    "try", "while", "with", "yield",
];
const GO: &[&str] = &[
    "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough", "false", "for", "func", "go", "goto", "if",
    "import", "interface", "map", "nil", "package", "range", "return", "select", "struct", "switch", "true", "type", "var",
];
const C: &[&str] = &[
    "auto", "bool", "break", "case", "char", "class", "const", "continue", "default", "delete", "do", "double", "else", "enum",
    "extern", "false", "float", "for", "if", "include", "int", "long", "namespace", "new", "nullptr", "private", "public", "return",
    "short", "signed", "sizeof", "static", "struct", "switch", "template", "this", "true", "typedef", "union", "unsigned", "using",
    "virtual", "void", "while",
];
const SHELL: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in", "local", "return", "then", "until",
    "while",
];
const RUBY: &[&str] = &[
    "begin", "class", "def", "do", "else", "elsif", "end", "ensure", "false", "if", "module", "nil", "require", "rescue", "return",
    "self", "true", "unless", "until", "when", "while", "yield",
];
const SQL: &[&str] = &[
    "and", "as", "by", "create", "delete", "from", "group", "insert", "into", "join", "left", "limit", "not", "null", "on", "or",
    "order", "select", "set", "table", "update", "values", "where",
];
const DATA: &[&str] = &["true", "false", "null", "yes", "no"];

fn lang(name: &str) -> Option<Lang> {
    let c_like = |keywords| Lang { keywords, line_comments: &["//"], block_comment: Some(("/*", "*/")), types: true, single_quotes: true };
    let name = name.trim().to_ascii_lowercase();
    let first = name.split([' ', ',', '{']).next().unwrap_or_default();
    Some(match first {
        "rust" | "rs" => Lang { single_quotes: false, ..c_like(RUST) },
        "swift" => c_like(SWIFT),
        "kotlin" | "kt" | "kts" | "java" | "scala" => c_like(KOTLIN),
        "js" | "javascript" | "jsx" | "ts" | "typescript" | "tsx" | "mjs" | "cjs" => c_like(JS),
        "go" | "golang" => c_like(GO),
        "c" | "h" | "cpp" | "c++" | "cc" | "hpp" | "objc" | "objective-c" | "cs" | "csharp" | "zig" | "dart" => c_like(C),
        "python" | "py" => Lang { keywords: PYTHON, line_comments: &["#"], block_comment: None, types: true, single_quotes: true },
        "sh" | "bash" | "shell" | "zsh" | "fish" | "console" | "shellsession" | "powershell" | "ps1" => {
            Lang { keywords: SHELL, line_comments: &["#"], block_comment: None, types: false, single_quotes: true }
        }
        "ruby" | "rb" => Lang { keywords: RUBY, line_comments: &["#"], block_comment: None, types: true, single_quotes: true },
        "sql" => Lang { keywords: SQL, line_comments: &["--"], block_comment: Some(("/*", "*/")), types: false, single_quotes: true },
        "json" | "jsonc" | "json5" => Lang { keywords: DATA, line_comments: &["//"], block_comment: None, types: false, single_quotes: false },
        "toml" | "yaml" | "yml" | "ini" | "conf" | "dockerfile" | "make" | "makefile" => {
            Lang { keywords: DATA, line_comments: &["#"], block_comment: None, types: false, single_quotes: true }
        }
        "css" | "scss" | "less" => Lang { keywords: &[], line_comments: &[], block_comment: Some(("/*", "*/")), types: false, single_quotes: true },
        _ => return None,
    })
}

fn is_diff(language: &str) -> bool {
    matches!(language.trim().to_ascii_lowercase().as_str(), "diff" | "patch" | "udiff")
}

fn push_token(out: &mut Vec<CodeToken>, text: &str, kind: TokenKind) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.kind == kind
    {
        last.text.push_str(text);
        return;
    }
    out.push(CodeToken { text: text.to_owned(), kind });
}

/// Code split into coloured tokens. Concatenating the tokens' text gives
/// `code` back exactly. A language it doesn't know is one plain token.
#[boltffi::export]
pub fn highlight(code: String, language: String) -> Vec<CodeToken> {
    let mut out = Vec::new();
    if is_diff(&language) {
        for line in code.split_inclusive('\n') {
            let kind = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
                TokenKind::Meta
            } else if line.starts_with('+') {
                TokenKind::Added
            } else if line.starts_with('-') {
                TokenKind::Removed
            } else {
                TokenKind::Plain
            };
            push_token(&mut out, line, kind);
        }
        return out;
    }
    let Some(lang) = lang(&language) else {
        push_token(&mut out, &code, TokenKind::Plain);
        return out;
    };
    let text = code.as_str();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        // Comments.
        if lang.line_comments.iter().any(|p| rest.starts_with(*p)) {
            let end = rest.find('\n').unwrap_or(rest.len());
            push_token(&mut out, &rest[..end], TokenKind::Comment);
            i += end;
            continue;
        }
        if let Some((open, close)) = lang.block_comment
            && rest.starts_with(open)
        {
            let end = rest[open.len()..].find(close).map(|e| e + open.len() + close.len()).unwrap_or(rest.len());
            push_token(&mut out, &rest[..end], TokenKind::Comment);
            i += end;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        // Strings.
        if c == '"' || c == '`' || (c == '\'' && lang.single_quotes) {
            let open = c.len_utf8();
            let mut end = rest.len();
            let mut escaped = false;
            for (ix, ch) in rest[open..].char_indices() {
                let at = open + ix;
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == c {
                    end = at + ch.len_utf8();
                    break;
                } else if ch == '\n' && c != '`' {
                    end = at;
                    break;
                }
            }
            push_token(&mut out, &rest[..end], TokenKind::String);
            i += end;
            continue;
        }
        // Numbers.
        if c.is_ascii_digit() {
            let end = rest.find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '.' || ch == '_')).unwrap_or(rest.len());
            push_token(&mut out, &rest[..end], TokenKind::Number);
            i += end;
            continue;
        }
        // Words.
        if c.is_alphabetic() || c == '_' || c == '$' || c == '@' {
            let end = rest[c.len_utf8()..]
                .find(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '-' && lang.keywords == SHELL))
                .map(|e| e + c.len_utf8())
                .unwrap_or(rest.len());
            let word = &rest[..end];
            let next = rest[end..].trim_start_matches(' ').chars().next();
            let kind = if lang.keywords.contains(&word) {
                TokenKind::Keyword
            } else if lang.types && word.chars().next().is_some_and(char::is_uppercase) {
                TokenKind::Type
            } else if next == Some('(') {
                TokenKind::Function
            } else {
                TokenKind::Plain
            };
            push_token(&mut out, word, kind);
            i += end;
            continue;
        }
        let len = c.len_utf8();
        push_token(&mut out, &rest[..len], TokenKind::Plain);
        i += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[MdSpan]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn blocks_keep_structure_and_style() {
        let md = "# Title\n\nSome **bold** and *it* with `code` and [a link](https://x.dev).\n\n\
                  - one\n- [x] done\n  1. nested\n\n> quoted\n\n---\n\n| a | b |\n|---|---|\n| 1 | **2** |\n";
        let blocks = parse_markdown(md.into());
        let kinds: Vec<BlockKind> = blocks.iter().map(|b| b.kind).collect();
        assert_eq!(
            kinds,
            [
                BlockKind::Heading,
                BlockKind::Paragraph,
                BlockKind::ListItem,
                BlockKind::ListItem,
                BlockKind::ListItem,
                BlockKind::Paragraph,
                BlockKind::Rule,
                BlockKind::Table
            ]
        );
        assert_eq!(blocks[0].level, 1);
        let p = &blocks[1].spans;
        assert!(p.iter().any(|s| s.bold && s.text == "bold"));
        assert!(p.iter().any(|s| s.italic && s.text == "it"));
        assert!(p.iter().any(|s| s.code && s.text == "code"));
        assert!(p.iter().any(|s| s.link.as_deref() == Some("https://x.dev") && s.text == "a link"));
        assert_eq!((blocks[2].marker.as_str(), blocks[2].depth, blocks[2].checked), ("•", 1, None));
        assert_eq!((blocks[3].checked, text(&blocks[3].spans)), (Some(true), "done".into()));
        assert_eq!((blocks[4].marker.as_str(), blocks[4].depth), ("1.", 2));
        assert_eq!((blocks[5].quote, text(&blocks[5].spans)), (1, "quoted".into()));
        let table = &blocks[7];
        assert_eq!(table.rows.len(), 2);
        assert_eq!(text(&table.rows[1].cells[1].spans), "2");
        assert!(table.rows[1].cells[1].spans[0].bold);
    }

    #[test]
    fn code_math_and_diagrams_come_through_as_source() {
        let md = "```rust\nfn main() { let x = 1; } // hi\n```\n\n$$\nx^2\n$$\n\nInline $a+b$.\n\n```mermaid\ngraph TD; A-->B\n```\n";
        let blocks = parse_markdown(md.into());
        assert_eq!(blocks[0].kind, BlockKind::Code);
        assert_eq!(blocks[0].language, "rust");
        let tokens = &blocks[0].tokens;
        assert_eq!(tokens.iter().map(|t| t.text.as_str()).collect::<String>(), blocks[0].code);
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Keyword && t.text == "fn"));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Function && t.text == "main"));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Number && t.text == "1"));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Comment && t.text == "// hi"));
        assert_eq!((blocks[1].kind, blocks[1].code.as_str()), (BlockKind::Math, "x^2"));
        assert!(blocks[2].spans.iter().any(|s| s.math && s.text == "a+b"));
        assert_eq!((blocks[3].kind, blocks[3].code.as_str()), (BlockKind::Diagram, "graph TD; A-->B"));
    }

    #[test]
    fn highlighting_round_trips_and_handles_diffs_and_strings() {
        for (code, lang) in [
            ("let s = \"a \\\" b\"; 'c'", "js"),
            ("x = 'unterminated", "python"),
            ("# comment\nkey = \"v\"", "toml"),
            ("fn a<'a>(x: &'a str) {}", "rust"),
            ("plain é text", "nope"),
            ("SELECT * FROM t -- note", "sql"),
        ] {
            let tokens = highlight(code.into(), lang.into());
            assert_eq!(tokens.iter().map(|t| t.text.as_str()).collect::<String>(), code, "{lang}");
        }
        let tokens = highlight("let s = \"a \\\" b\"; x".into(), "js".into());
        assert!(tokens.iter().any(|t| t.kind == TokenKind::String && t.text == "\"a \\\" b\""), "{tokens:?}");
        let diff = highlight("@@ -1 +1 @@\n-old\n+new\n same\n".into(), "diff".into());
        let kinds: Vec<TokenKind> = diff.iter().map(|t| t.kind).collect();
        assert_eq!(kinds, [TokenKind::Meta, TokenKind::Removed, TokenKind::Added, TokenKind::Plain]);
        assert_eq!(parse_markdown("   ".into()), vec![]);
        let raw = parse_markdown("<b>not html</b>".into());
        assert!(text(&raw[0].spans).contains("<b>"));
    }
}
