import OrbitCore
import SwiftUI

/// One thread's timeline, windowed: the list knows every row's id, and a
/// row is read from the core only when its cell appears. Each cell watches
/// its own row, so a streamed change redraws one cell.
struct ThreadView: View {
    @Environment(AppModel.self) private var model
    let id: UInt64
    @State private var timeline: TimelineModel?
    @State private var scrolledToEnd = false

    var body: some View {
        Group {
            if let timeline {
                TimelineList(timeline: timeline, scrolledToEnd: $scrolledToEnd)
            } else {
                ProgressView()
            }
        }
        .navigationTitle(model.thread(id)?.title ?? "Thread")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let row = model.thread(id) {
                ToolbarItem(placement: .topBarTrailing) {
                    Menu {
                        Button(row.pinned ? "Unpin" : "Pin", systemImage: row.pinned ? "pin.slash" : "pin") {
                            model.act(row, row.pinned ? .unpin : .pin, done: row.pinned ? "Unpinned" : "Pinned")
                        }
                        Button(row.section == .settled ? "Unsettle" : "Settle", systemImage: "checkmark.circle") {
                            model.act(row, row.section == .settled ? .unsettle : .settle, done: row.section == .settled ? "Back in Active" : "Settled")
                        }
                        Button("Mark unread", systemImage: "envelope.badge") {
                            model.act(row, .markUnread, done: "Marked unread")
                        }
                        Button("Archive", systemImage: "archivebox", role: .destructive) {
                            model.act(row, .archive, done: "Archived")
                        }
                    } label: {
                        Label("Thread actions", systemImage: "ellipsis.circle")
                    }
                }
            }
        }
        .onAppear { timeline = model.timeline(for: id) }
        .onDisappear { model.closeTimeline(id) }
    }
}

private struct TimelineList: View {
    @Environment(AppModel.self) private var model
    let timeline: TimelineModel
    @Binding var scrolledToEnd: Bool

    var body: some View {
        ScrollViewReader { proxy in
            List {
                if timeline.hasEarlier {
                    HStack {
                        Spacer()
                        ProgressView().controlSize(.small)
                        Text("Earlier turns").font(.footnote).foregroundStyle(.secondary)
                        Spacer()
                    }
                    .listRowSeparator(.hidden)
                    .onAppear { timeline.loadEarlier() }
                }
                if timeline.fromCache {
                    Label("Saved copy: the latest arrives when connected.", systemImage: "icloud.slash")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .listRowSeparator(.hidden)
                }
                ForEach(timeline.ids, id: \.self) { id in
                    RowCell(box: timeline.box(id), timeline: timeline)
                        .id(id)
                        .listRowSeparator(.hidden)
                        .onAppear { timeline.ensureLoaded(id) }
                }
                if timeline.ids.isEmpty {
                    ContentUnavailableView("Nothing here yet", systemImage: "text.bubble", description: Text("Messages arrive as the agent works."))
                }
            }
            .listStyle(.plain)
            .onChange(of: timeline.ids.count) { _, count in
                guard count > 0, let last = timeline.ids.last else { return }
                if !scrolledToEnd {
                    scrolledToEnd = true
                    proxy.scrollTo(last, anchor: .bottom)
                }
            }
        }
    }
}

/// One row; it observes only its own box.
private struct RowCell: View {
    let box: RowBox
    let timeline: TimelineModel

    var body: some View {
        if let row = box.row {
            switch row.shape(in: timeline) {
            case .hidden:
                EmptyView()
            case .fold(let key, let line, let open):
                Button {
                    timeline.toggle(key)
                } label: {
                    Label(line, systemImage: open ? "chevron.down" : "chevron.right")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .accessibilityHint(open ? "Hides this attempt" : "Shows this attempt")
                if open { TimelineRowView(row: row, timeline: timeline) }
            case .row:
                TimelineRowView(row: row, timeline: timeline)
            }
        } else {
            // Not read yet: a placeholder of a plausible height.
            RoundedRectangle(cornerRadius: 6).fill(.quaternary).frame(height: 44)
                .accessibilityHidden(true)
        }
    }
}

/// How each kind of row draws.
struct TimelineRowView: View {
    let row: TimelineRow
    let timeline: TimelineModel
    @State private var expanded = false

    var body: some View {
        switch row.kind {
        case .user:
            HStack {
                Spacer(minLength: 40)
                Text(row.text)
                    .padding(10)
                    .background(Color.accentColor.opacity(0.15), in: RoundedRectangle(cornerRadius: 14))
                    .textSelection(.enabled)
            }
            .accessibilityLabel("You: \(row.text)")
        case .assistant:
            MarkdownView(blocks: timeline.blocks(for: row))
        case .reasoning:
            DisclosureGroup(isExpanded: $expanded) {
                Text(row.text).font(.footnote).foregroundStyle(.secondary).textSelection(.enabled)
            } label: {
                Label(row.status == .streaming ? "Thinking…" : "Thought", systemImage: "brain")
                    .font(.footnote).foregroundStyle(.secondary)
            }
        case .tool:
            ToolRow(row: row, expanded: $expanded)
        case .subagent:
            VStack(alignment: .leading, spacing: 4) {
                Label(row.title.isEmpty ? "Subagent" : row.title, systemImage: "person.2")
                    .font(.subheadline.weight(.semibold))
                if !row.detail.isEmpty {
                    Text(row.detail).font(.footnote).foregroundStyle(.secondary).lineLimit(expanded ? nil : 3)
                }
                if !row.text.isEmpty && expanded {
                    MarkdownView(blocks: timeline.blocks(for: row))
                }
                StatusLine(status: row.status, exitCode: nil)
            }
            .padding(10)
            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
            .onTapGesture { expanded.toggle() }
        case .plan:
            VStack(alignment: .leading, spacing: 6) {
                Label("Plan", systemImage: "list.bullet.clipboard").font(.subheadline.weight(.semibold))
                MarkdownView(blocks: timeline.blocks(for: row))
            }
            .padding(10)
            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
        case .request:
            if let card = row.request {
                RequestCardView(card: card)
                    .padding(10)
                    .background(Color.orange.opacity(row.awaiting ? 0.08 : 0.03), in: RoundedRectangle(cornerRadius: 10))
            }
        case .notice:
            Label(row.text, systemImage: row.status == .failed ? "exclamationmark.triangle" : "info.circle")
                .font(.footnote)
                .foregroundStyle(row.status == .failed ? .red : .secondary)
        case .turnEnd:
            HStack {
                Rectangle().fill(.quaternary).frame(height: 1)
                Text(row.text.isEmpty ? row.title : row.text)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize()
                Rectangle().fill(.quaternary).frame(height: 1)
            }
            .accessibilityElement(children: .combine)
        case .handoff:
            Label(row.title.isEmpty ? row.text : row.title, systemImage: "arrow.triangle.branch")
                .font(.footnote).foregroundStyle(.secondary)
        }
    }
}

/// A tool call: its command, its exit code, and its output on demand.
private struct ToolRow: View {
    let row: TimelineRow
    @Binding var expanded: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Button {
                expanded.toggle()
            } label: {
                HStack(alignment: .firstTextBaseline) {
                    Image(systemName: "terminal").foregroundStyle(.secondary)
                    Text(row.title.isEmpty ? "Tool" : row.title)
                        .font(.footnote.monospaced())
                        .lineLimit(expanded ? nil : 1)
                    Spacer()
                    StatusLine(status: row.status, exitCode: row.exitCode)
                }
            }
            .buttonStyle(.plain)
            if expanded && !row.text.isEmpty {
                ScrollView(.horizontal) {
                    Text(row.text).font(.caption.monospaced()).fixedSize().textSelection(.enabled)
                }
                .frame(maxHeight: 320)
            }
        }
        .padding(8)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
        .accessibilityElement(children: .combine)
        .accessibilityHint(expanded ? "Hides the output" : "Shows the output")
    }
}

private struct StatusLine: View {
    let status: RowStatus
    let exitCode: Int32?

    var body: some View {
        switch status {
        case .streaming:
            ProgressView().controlSize(.mini)
        case .done:
            if let exitCode, exitCode != 0 {
                Text("exit \(exitCode)").font(.caption2.monospaced()).foregroundStyle(.red)
            } else {
                Image(systemName: "checkmark").font(.caption2).foregroundStyle(.green)
            }
        case .failed:
            Text(exitCode.map { "exit \($0)" } ?? "failed").font(.caption2.monospaced()).foregroundStyle(.red)
        case .cancelled:
            Text("stopped").font(.caption2).foregroundStyle(.secondary)
        case .queued:
            Text("queued").font(.caption2).foregroundStyle(.secondary)
        }
    }
}
