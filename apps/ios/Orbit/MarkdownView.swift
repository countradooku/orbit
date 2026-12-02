import OrbitCore
import SwiftUI

/// Blocks the core parsed (`parseMarkdown`), drawn natively. Swift never
/// parses Markdown itself.
struct MarkdownView: View {
    let blocks: [MdBlock]

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                BlockView(block: block)
                    .padding(.leading, CGFloat(block.quote) * 10)
                    .overlay(alignment: .leading) {
                        if block.quote > 0 {
                            Rectangle().fill(.quaternary).frame(width: 3)
                        }
                    }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct BlockView: View {
    let block: MdBlock

    var body: some View {
        switch block.kind {
        case .paragraph:
            Text(attributed(block.spans)).textSelection(.enabled)
        case .heading:
            Text(attributed(block.spans))
                .font(block.level <= 1 ? .title2.bold() : block.level == 2 ? .title3.bold() : .headline)
                .accessibilityAddTraits(.isHeader)
        case .listItem:
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                if let checked = block.checked {
                    Image(systemName: checked ? "checkmark.square" : "square").font(.footnote)
                } else {
                    Text(block.marker.isEmpty ? " " : block.marker).monospacedDigit()
                }
                Text(attributed(block.spans)).textSelection(.enabled)
            }
            .padding(.leading, CGFloat(max(Int(block.depth) - 1, 0)) * 16)
        case .code:
            CodeBlockView(language: block.language, code: block.code, tokens: block.tokens)
        case .math, .diagram:
            SourceCard(block: block)
        case .rule:
            Divider()
        case .table:
            TableBlock(rows: block.rows)
        }
    }
}

/// A formula or a diagram, as its source until the desktop's Rust layout
/// for them can be shared; the toggle shows it as it was written or wraps it.
private struct SourceCard: View {
    let block: MdBlock
    @State private var wrapped = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Label(block.kind == .math ? "Formula" : "Diagram", systemImage: block.kind == .math ? "function" : "flowchart")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                Spacer()
                Button(wrapped ? "As written" : "Wrap") { wrapped.toggle() }.font(.caption)
            }
            if wrapped {
                Text(block.code).font(.callout.monospaced()).textSelection(.enabled)
            } else {
                ScrollView(.horizontal) {
                    Text(block.code).font(.callout.monospaced()).fixedSize().textSelection(.enabled)
                }
            }
        }
        .padding(10)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
    }
}

private struct TableBlock: View {
    let rows: [MdTableRow]

    var body: some View {
        ScrollView(.horizontal) {
            Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 6) {
                ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                    GridRow {
                        ForEach(Array(row.cells.enumerated()), id: \.offset) { _, cell in
                            Text(attributed(cell.spans)).font(index == 0 ? .subheadline.bold() : .subheadline)
                        }
                    }
                    if index == 0 { Divider() }
                }
            }
            .padding(8)
        }
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
    }
}

/// Code with the core's highlighting, scrolling sideways rather than
/// wrapping.
struct CodeBlockView: View {
    let language: String
    let code: String
    let tokens: [CodeToken]

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if !language.isEmpty {
                Text(language).font(.caption2.weight(.semibold)).foregroundStyle(.secondary)
            }
            ScrollView(.horizontal) {
                Text(highlighted).font(.footnote.monospaced()).fixedSize().textSelection(.enabled)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
    }

    private var highlighted: AttributedString {
        guard !tokens.isEmpty else { return AttributedString(code.trimmingCharacters(in: .newlines)) }
        var out = AttributedString()
        for token in tokens {
            var part = AttributedString(token.text)
            part.foregroundColor = token.kind.color
            if token.kind == .removed || token.kind == .added {
                part.backgroundColor = token.kind.color.opacity(0.12)
            }
            out += part
        }
        while out.characters.last == "\n" {
            out.removeSubrange(out.index(beforeCharacter: out.endIndex)..<out.endIndex)
        }
        return out
    }
}

extension TokenKind {
    var color: Color {
        switch self {
        case .plain: .primary
        case .keyword: .purple
        case .string: .red
        case .comment: .secondary
        case .number: .blue
        case .type: .teal
        case .function: .indigo
        case .added: .green
        case .removed: .red
        case .meta: .secondary
        }
    }
}

/// Spans as one attributed string.
func attributed(_ spans: [MdSpan]) -> AttributedString {
    var out = AttributedString()
    for span in spans {
        var part = AttributedString(span.text)
        var intent: InlinePresentationIntent = []
        if span.bold { intent.insert(.stronglyEmphasized) }
        if span.italic { intent.insert(.emphasized) }
        if span.code || span.math { intent.insert(.code) }
        if span.strike { intent.insert(.strikethrough) }
        if !intent.isEmpty { part.inlinePresentationIntent = intent }
        if span.code || span.math {
            part.font = .body.monospaced()
            part.backgroundColor = Color(.secondarySystemBackground)
        }
        if let link = span.link, let url = URL(string: link) {
            part.link = url
        }
        out += part
    }
    return out
}
