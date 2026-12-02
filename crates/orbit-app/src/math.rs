//! Math in replies (Settings › Chat › Render math): `$…$` and `$$…$$`
//! written with Unicode symbols, superscripts and subscripts, before the
//! reply reaches the Markdown view. A native renderer has no KaTeX, and
//! the common cases (Greek letters, operators, powers, indices, fractions,
//! roots, sets) read well as text; anything unknown keeps its name.
//!
//! Code (fenced blocks and inline spans) is never touched, and a dollar
//! sign only opens math the way Pandoc reads it: not followed by a space,
//! the closing one not preceded by a space nor followed by a digit, so
//! "$5 and $10" stays money.

/// `text` with its math rendered; unchanged when it has none.
pub fn render(text: &str) -> String {
    if !text.contains('$') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut prose = String::new();
    let mut in_fence = false;
    for line in text.split_inclusive('\n') {
        let fence = line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~");
        if in_fence || fence {
            out.push_str(&render_prose(&std::mem::take(&mut prose)));
            out.push_str(line);
            if fence {
                in_fence = !in_fence;
            }
        } else {
            prose.push_str(line);
        }
    }
    out.push_str(&render_prose(&prose));
    out
}

/// Math in text outside code fences, leaving inline code spans alone.
fn render_prose(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < text.len() {
        match bytes[i] {
            b'`' => {
                // An inline code span: up to the same run of backticks.
                let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
                let ticks = &text[i..i + run];
                match text[i + run..].find(ticks) {
                    Some(end) => {
                        let stop = i + run + end + run;
                        out.push_str(&text[i..stop]);
                        i = stop;
                    }
                    None => {
                        out.push_str(ticks);
                        i += run;
                    }
                }
            }
            b'\\' if bytes.get(i + 1) == Some(&b'$') => {
                out.push_str("\\$");
                i += 2;
            }
            b'$' if bytes.get(i + 1) == Some(&b'$') => match text[i + 2..].find("$$") {
                Some(end) => {
                    let body = text[i + 2..i + 2 + end].split_whitespace().collect::<Vec<_>>().join(" ");
                    out.push_str(&escape(&tex(&body)));
                    i += 2 + end + 2;
                }
                None => {
                    out.push_str("$$");
                    i += 2;
                }
            },
            b'$' => match inline_end(text, i) {
                Some(end) => {
                    out.push_str(&escape(&tex(&text[i + 1..end])));
                    i = end + 1;
                }
                None => {
                    out.push('$');
                    i += 1;
                }
            },
            _ => {
                let c = text[i..].chars().next().unwrap_or_default();
                out.push(c);
                i += c.len_utf8().max(1);
            }
        }
    }
    out
}

/// The closing `$` of inline math opened at `start`, by Pandoc's rules.
fn inline_end(text: &str, start: usize) -> Option<usize> {
    let rest = &text[start + 1..];
    if rest.starts_with(char::is_whitespace) || rest.is_empty() {
        return None;
    }
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let mut from = 0;
    while let Some(off) = rest[from..line_end].find('$') {
        let at = from + off;
        let before = rest[..at].chars().next_back();
        let after = rest[at + 1..].chars().next();
        if at > 0 && before.is_some_and(|c| !c.is_whitespace() && c != '\\') && !after.is_some_and(|c| c.is_ascii_digit()) {
            return Some(start + 1 + at);
        }
        from = at + 1;
    }
    None
}

/// Escapes what Markdown would read as emphasis or an escape.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '*' | '_' | '\\' | '`' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// TeX math as Unicode text.
pub fn tex(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = String::new();
    while i < chars.len() {
        out.push_str(&atom(&chars, &mut i));
    }
    out
}

/// Converts one atom at `i` (a command with its arguments, a group, a
/// script or a character) and moves past it.
fn atom(chars: &[char], i: &mut usize) -> String {
    let c = chars[*i];
    *i += 1;
    match c {
        '\\' => command(chars, i),
        '{' => {
            let inner = group(chars, i);
            tex(&inner)
        }
        '}' => String::new(),
        '^' => script(&argument(chars, i), superscript, "^"),
        '_' => script(&argument(chars, i), subscript, "_"),
        '~' => " ".into(),
        '*' => "∗".into(),
        '-' => "−".into(),
        c => c.to_string(),
    }
}

/// The text of a `{…}` group whose `{` was just read, without its braces.
fn group(chars: &[char], i: &mut usize) -> String {
    let mut depth = 1;
    let start = *i;
    while *i < chars.len() {
        match chars[*i] {
            '\\' => *i += 1,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let inner: String = chars[start..*i].iter().collect();
                    *i += 1;
                    return inner;
                }
            }
            _ => {}
        }
        *i += 1;
    }
    chars[start..].iter().collect()
}

/// The next argument, converted: a group, a command or one character.
fn argument(chars: &[char], i: &mut usize) -> String {
    while *i < chars.len() && chars[*i] == ' ' {
        *i += 1;
    }
    if *i >= chars.len() {
        return String::new();
    }
    atom(chars, i)
}

/// A raw `{…}` argument (for `\text`), not converted.
fn raw_argument(chars: &[char], i: &mut usize) -> String {
    while *i < chars.len() && chars[*i] == ' ' {
        *i += 1;
    }
    match chars.get(*i) {
        Some('{') => {
            *i += 1;
            group(chars, i)
        }
        Some(c) => {
            *i += 1;
            c.to_string()
        }
        None => String::new(),
    }
}

fn command(chars: &[char], i: &mut usize) -> String {
    let start = *i;
    while *i < chars.len() && chars[*i].is_ascii_alphabetic() {
        *i += 1;
    }
    if *i == start {
        // A one-character command: `\,` `\{` `\\` and the like.
        let Some(&c) = chars.get(*i) else { return String::new() };
        *i += 1;
        return match c {
            ',' | ';' | ':' | ' ' | '!' => if c == '!' { String::new() } else { " ".into() },
            '\\' => " ".into(),
            c => c.to_string(),
        };
    }
    let name: String = chars[start..*i].iter().collect();
    match name.as_str() {
        "frac" | "dfrac" | "tfrac" => {
            let (a, b) = (argument(chars, i), argument(chars, i));
            if a.chars().count() == 1 && b.chars().count() == 1 { format!("{a}⁄{b}") } else { format!("{}/{}", paren(&a), paren(&b)) }
        }
        "sqrt" => {
            let index = if chars.get(*i) == Some(&'[') {
                let end = chars[*i..].iter().position(|c| *c == ']').map_or(chars.len(), |p| *i + p);
                let n: String = chars[*i + 1..end.min(chars.len())].iter().collect();
                *i = (end + 1).min(chars.len());
                n
            } else {
                String::new()
            };
            let root = match index.as_str() {
                "" | "2" => "√",
                "3" => "∛",
                "4" => "∜",
                n => return format!("{}√{}", script(n, superscript, "^"), paren(&argument(chars, i))),
            };
            format!("{root}{}", paren(&argument(chars, i)))
        }
        "text" | "mathrm" | "textrm" | "mathit" | "textit" | "mathbf" | "textbf" | "operatorname" | "mbox" => {
            raw_argument(chars, i)
        }
        "mathbb" => raw_argument(chars, i).chars().map(double_struck).collect(),
        "left" | "right" | "big" | "Big" | "bigg" | "Bigg" | "displaystyle" | "limits" => String::new(),
        "quad" | "qquad" => "  ".into(),
        name => symbol(name).map_or_else(|| name.to_owned(), str::to_owned),
    }
}

/// `s` in parentheses unless it is a single character.
fn paren(s: &str) -> String {
    if s.chars().count() <= 1 { s.to_owned() } else { format!("({s})") }
}

/// `s` as superscript or subscript characters, or `mark(s)` when one of
/// them has no such form.
fn script(s: &str, map: fn(char) -> Option<char>, mark: &str) -> String {
    match s.chars().map(map).collect::<Option<String>>() {
        Some(scripted) if !s.is_empty() => scripted,
        _ if s.chars().count() == 1 => format!("{mark}{s}"),
        _ => format!("{mark}({s})"),
    }
}

fn superscript(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' | '−' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'n' => 'ⁿ',
        'i' => 'ⁱ',
        'T' => 'ᵀ',
        '′' => '′',
        _ => return None,
    })
}

fn subscript(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' | '−' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'x' => 'ₓ',
        _ => return None,
    })
}

fn double_struck(c: char) -> char {
    match c {
        'R' => 'ℝ',
        'N' => 'ℕ',
        'Z' => 'ℤ',
        'Q' => 'ℚ',
        'C' => 'ℂ',
        'P' => 'ℙ',
        'E' => '𝔼',
        c => c,
    }
}

fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" | "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" | "vartheta" => "θ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" | "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "times" => "×",
        "cdot" => "⋅",
        "div" => "÷",
        "pm" => "±",
        "mp" => "∓",
        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "ne" | "neq" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "propto" => "∝",
        "infty" => "∞",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "oint" => "∮",
        "partial" => "∂",
        "nabla" => "∇",
        "in" => "∈",
        "notin" => "∉",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "cup" => "∪",
        "cap" => "∩",
        "emptyset" | "varnothing" => "∅",
        "forall" => "∀",
        "exists" => "∃",
        "neg" | "lnot" => "¬",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "to" | "rightarrow" => "→",
        "leftarrow" | "gets" => "←",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "leftrightarrow" => "↔",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "ldots" | "dots" | "cdots" => "…",
        "prime" => "′",
        "circ" => "∘",
        "degree" => "°",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "log" => "log",
        "ln" => "ln",
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "exp" => "exp",
        "lim" => "lim",
        "max" => "max",
        "min" => "min",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_math_reads_as_text() {
        assert_eq!(tex(r"\alpha^2 + \beta_{i} \le \frac{1}{2}"), "α² + βᵢ ≤ 1⁄2");
        assert_eq!(tex(r"\sum_{k=1}^{n} k^{2}"), "∑ₖ₌₁ⁿ k²");
        assert_eq!(tex(r"\sqrt{x+1} \in \mathbb{R}"), "√(x+1) ∈ ℝ");
        assert_eq!(tex(r"\frac{a+b}{2}"), "(a+b)/2");
        assert_eq!(tex(r"e^{i\pi} = -1"), "e^(iπ) = −1");
        assert_eq!(tex(r"\text{if } x \to \infty"), "if  x → ∞");
        assert_eq!(tex(r"\unknown"), "unknown");
    }

    #[test]
    fn dollars_open_math_only_as_pandoc_reads_them() {
        assert_eq!(render("Costs $5 and $10."), "Costs $5 and $10.");
        assert_eq!(render("So $x^2$ grows."), "So x² grows.");
        assert_eq!(render("Area: $$\\pi r^2$$"), "Area: π r²");
        assert_eq!(render("Not $ math $ here"), "Not $ math $ here");
        assert_eq!(render(r"an escaped \$x$"), r"an escaped \$x$");
        assert_eq!(render("Subscripts $a_n$ stay literal"), "Subscripts aₙ stay literal");
        assert_eq!(render("Index $x_{ab}$"), "Index x\\_(ab)", "Markdown emphasis characters are escaped");
    }

    #[test]
    fn code_is_left_alone() {
        let text = "Use `$x$` or:\n```sh\necho $HOME $x$\n```\nThen $\\alpha$.";
        assert_eq!(render(text), "Use `$x$` or:\n```sh\necho $HOME $x$\n```\nThen α.");
    }
}
