# Conformance

Every construct T3 Code's chat Markdown renders, once. `tests/conformance.rs`
prepares this file, parses it the way the reply view does (GFM with math),
and checks each one.

## Inline text

Plain, *emphasis*, **strong**, ***both***, ~~struck~~, `code`, and a hard  
break. 中文的**「強調」**です and ~~削除~~、too.

Escapes: \*not emphasis\*, a price of $5 and $10 stays money.

## Links

A [web link](https://example.com "Example"), an autolink <https://example.com/a>,
a bare https://example.com/b address, a [heading anchor](#tables), a
[thread link](orbit://thread/thr_2a) and a mail link <mailto:a@example.com>.

File links: [the parser](src/parser.rs:12-20), [a page](apps/web/index.ts),
[the server's](apps/server/index.ts#L4), `crates/core/src/lib.rs` in code,
/Users/me/repo/README.md in prose, and C:\repo\src\main.rs on Windows.

## Lists

- one
- two
  - nested
1. first
2. second

- [ ] a task to do
- [x] a task done

## Quotes and callouts

> A plain quote.

> [!NOTE]
> Useful information.

> [!TIP]
> A helpful hint.

> [!IMPORTANT]
> Key information.

> [!WARNING]
> Needs attention.

> [!CAUTION]
> Risky.

`★ Insight ─────────────────────────────────────`
- Explanatory output styles write these.
`─────────────────────────────────────────────────`

## Tables

| Name | Value |
| :--- | ----: |
| alpha | 1 |
| beta | 2 |

## Code

```ts title="src/a.ts"
export const a = 1;
```

```rust src/main.rs
fn main() {}
```

```markdown
# A drafted README

With **formatting**.
```

## Diagrams

```mermaid
flowchart LR
  A[Start] --> B{Decide}
  B -->|Yes| C[OK]
  B -->|No| D[Cancel]
```

```mermaid
sequenceDiagram
  Alice->>Bob: Hi
  Bob-->>Alice: Hello
```

```mermaid
classDiagram
  class Animal {
    +name: String
    +speak()
  }
  Animal <|-- Dog
```

## Math

Inline $e^{i\pi} + 1 = 0$ and \(\sqrt{x^2+1}\) in a sentence.

$$
\sum_{i=1}^{n} i = \frac{n(n+1)}{2}
$$

\[
\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}
\]

$$\hat{x} + \vec{v} + \overline{AB} + \mathbf{F} + \mathcal{L} + \mathfrak{g}$$

```math
\begin{aligned} a &= b + c \\ d &= e \end{aligned}
```

$$
\begin{pmatrix} 1 & 2 \\ 3 & 4 \end{pmatrix} \begin{bmatrix} 1 \\ 0 \end{bmatrix}
$$

$$
f(x) = \begin{cases} 1 & x > 0 \\ 0 & \text{otherwise} \end{cases}
$$

$$
\begin{array}{cc} a & b \\ c & d \end{array}
$$

## Footnotes

A claim[^source] and another[^why].

[^why]: Because.
[^source]: From the docs.

## HTML

Press <kbd>Ctrl</kbd>+<kbd>C</kbd>. Water is H<sub>2</sub>O and x<sup>2</sup> is a square.<br>
A line after a break.

<img src="https://example.com/shot.png" alt="A screenshot">

<details>
<summary>More detail</summary>

Hidden **until opened**.
</details>

## Media

![A diagram](https://example.com/diagram.png)

![A recording](clips/demo.mp3)

![A screen capture](clips/demo.mp4)

## Codex

See :codex-file-citation{path="src/lib.rs" line_range_start=10 line_range_end=12} for the change.
Next, :codex-followup[run the tests]{prompt="Run the test suite and fix failures"}.

::artifact-template{artifact_kind=presentation display_name="Quarterly review" skill_name=artifact-template-deck skill_directory=/skills/deck}

## Direction

שלום, זו פסקה בעברית עם מילה English בתוכה.

مرحبا بالعالم

---

The end.
