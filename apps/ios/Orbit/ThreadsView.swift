import OrbitCore
import SwiftUI

/// The thread list: sections (needs you, working, pinned, active, snoozed,
/// settled), search, filters, and swipe actions with Undo.
struct ThreadsView: View {
    @Environment(AppModel.self) private var model
    @State private var filter = ThreadFilter()
    @State private var snoozing: ThreadRow?

    var body: some View {
        let sections = filter.sections(model.threads, projects: model.projects)
        List {
            ConnectionSection()
            ForEach(sections, id: \.0) { section, rows in
                Section {
                    ForEach(rows, id: \.id) { row in
                        NavigationLink(value: ThreadRoute(id: row.id)) {
                            ThreadCell(row: row, project: model.project(row.project)?.name)
                        }
                        .swipeActions(edge: .leading) { leading(row) }
                        .swipeActions(edge: .trailing) { trailing(row) }
                        .contextMenu { menu(row) }
                        .accessibilityIdentifier("thread.\(row.title)")
                    }
                } header: {
                    Text("\(section.title) · \(rows.count)")
                }
            }
            if sections.isEmpty {
                ContentUnavailableView {
                    Label(emptyTitle, systemImage: "bubble.left.and.bubble.right")
                } description: {
                    Text(emptyHint)
                }
            }
        }
        .navigationTitle(model.currentHost?.name ?? "Threads")
        .searchable(text: $filter.query, prompt: "Search threads")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) { FilterMenu(filter: $filter, projects: model.projects) }
        }
        .refreshable { model.reconnectNow() }
        .confirmationDialog("Snooze until", isPresented: .init(get: { snoozing != nil }, set: { if !$0 { snoozing = nil } }), presenting: snoozing) { row in
            ForEach(SnoozePreset.presets(now: Date())) { preset in
                Button(preset.label) {
                    model.act(row, .snooze(untilMs: preset.until.unixMs), done: "Snoozed")
                }
            }
        }
    }

    private var emptyTitle: String {
        filter.query.isEmpty && !filter.isActive ? "No threads yet" : "No matching threads"
    }

    private var emptyHint: String {
        filter.query.isEmpty && !filter.isActive
            ? "Threads started on the computer show up here."
            : "Try other words or clear the filters."
    }

    @ViewBuilder private func leading(_ row: ThreadRow) -> some View {
        if row.unread {
            Button { model.act(row, .markRead, done: "Marked read") } label: { Label("Read", systemImage: "envelope.open") }
                .tint(.blue)
        } else {
            Button { model.act(row, .markUnread, done: "Marked unread") } label: { Label("Unread", systemImage: "envelope.badge") }
                .tint(.blue)
        }
        if row.pinned {
            Button { model.act(row, .unpin, done: "Unpinned") } label: { Label("Unpin", systemImage: "pin.slash") }
                .tint(.yellow)
        } else {
            Button { model.act(row, .pin, done: "Pinned") } label: { Label("Pin", systemImage: "pin") }
                .tint(.yellow)
        }
    }

    @ViewBuilder private func trailing(_ row: ThreadRow) -> some View {
        Button { model.act(row, .archive, done: "Archived") } label: { Label("Archive", systemImage: "archivebox") }
            .tint(.gray)
        if row.section == .snoozed {
            Button { model.act(row, .unsnooze, done: "Woken") } label: { Label("Wake", systemImage: "sun.max") }
                .tint(.indigo)
        } else {
            Button { snoozing = row } label: { Label("Snooze", systemImage: "moon.zzz") }
                .tint(.indigo)
        }
        if row.section == .settled {
            Button { model.act(row, .unsettle, done: "Back in Active") } label: { Label("Unsettle", systemImage: "arrow.uturn.backward") }
                .tint(.green)
        } else {
            Button { model.act(row, .settle, done: "Settled") } label: { Label("Settle", systemImage: "checkmark.circle") }
                .tint(.green)
        }
    }

    @ViewBuilder private func menu(_ row: ThreadRow) -> some View {
        leading(row)
        trailing(row)
    }
}

/// The filter menu: a project and a few switches.
struct FilterMenu: View {
    @Binding var filter: ThreadFilter
    let projects: [ProjectRow]

    var body: some View {
        Menu {
            Picker("Project", selection: $filter.project) {
                Text("All projects").tag(UInt64?.none)
                ForEach(projects, id: \.id) { project in
                    Text(project.name).tag(UInt64?.some(project.id))
                }
            }
            Toggle("Unread only", isOn: $filter.unreadOnly)
            Toggle("Hide settled", isOn: $filter.hideSettled)
            if filter.isActive {
                Button("Clear filters", role: .destructive) {
                    filter.project = nil
                    filter.unreadOnly = false
                    filter.hideSettled = false
                }
            }
        } label: {
            Label("Filter", systemImage: filter.isActive ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle")
        }
        .accessibilityIdentifier("threads.filter")
    }
}

struct ThreadCell: View {
    let row: ThreadRow
    let project: String?

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Circle()
                .fill(row.glyph.color)
                .frame(width: 9, height: 9)
                .padding(.top, 6)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                HStack(alignment: .firstTextBaseline) {
                    Text(row.title)
                        .font(.body.weight(row.unread ? .semibold : .regular))
                        .lineLimit(2)
                    Spacer(minLength: 8)
                    Text(row.updatedMs.msDate.ago())
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                HStack(spacing: 6) {
                    Text(row.statusLabel)
                    if let project {
                        Text("·")
                        Text(project).lineLimit(1)
                    }
                    if row.queued > 0 {
                        Text("· \(row.queued) queued")
                    }
                    if let until = row.snoozedUntil {
                        Text("· until \(until.msDate.formatted(date: .omitted, time: .shortened))")
                    }
                }
                .font(.footnote)
                .foregroundStyle(.secondary)
            }
            if row.pending > 0 {
                Text("\(row.pending)")
                    .font(.caption.weight(.bold))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(.orange.opacity(0.2), in: Capsule())
                    .accessibilityLabel("\(row.pending) waiting for you")
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityHint(row.unread ? "Unread" : "")
    }
}
