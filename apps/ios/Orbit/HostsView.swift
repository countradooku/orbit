import OrbitCore
import SwiftUI

/// The paired computers: how each is reached, what waits there, and the
/// connection's problem with its fix. Tap one to switch to it.
struct HostsView: View {
    @Environment(AppModel.self) private var model
    @State private var pairing = false

    var body: some View {
        List {
            ConnectionSection()
            Section {
                ForEach(model.summaries, id: \.host.id) { summary in
                    NavigationLink(value: summary.host.id) {
                        HostCell(summary: summary, pingMs: summary.current ? model.pingMs : nil)
                    }
                    .accessibilityIdentifier("host.\(summary.host.name)")
                }
            } footer: {
                Text("The counts of a computer you aren’t connected to are as of the last time you were.")
            }
            Section {
                Button {
                    pairing = true
                } label: {
                    Label("Pair another computer", systemImage: "plus")
                }
                .accessibilityIdentifier("hosts.pair")
            }
        }
        .navigationTitle("Computers")
        .navigationDestination(for: String.self) { id in
            if let summary = model.summaries.first(where: { $0.host.id == id }) {
                HostDetailView(summary: summary)
            }
        }
        .refreshable {
            model.reconnectNow()
            model.refreshHosts()
        }
        .sheet(isPresented: $pairing) { NavigationStack { PairView() } }
        .onAppear { model.refreshHosts() }
    }
}

struct HostCell: View {
    let summary: HostSummary
    let pingMs: UInt64?

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: summary.route.symbol)
                .foregroundStyle(summary.current ? Color.accentColor : .secondary)
                .frame(width: 24)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(summary.host.name).font(.body.weight(.semibold))
                    if summary.current {
                        Text("Connected").font(.caption2.weight(.semibold))
                            .padding(.horizontal, 6).padding(.vertical, 2)
                            .background(Color.accentColor.opacity(0.15), in: Capsule())
                    }
                }
                Text(summary.summary).font(.subheadline)
                    .foregroundStyle(summary.waiting > 0 ? .orange : .secondary)
                Text(detail).font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            if summary.waiting > 0 {
                Text("\(summary.waiting)")
                    .font(.caption.weight(.bold))
                    .padding(.horizontal, 7).padding(.vertical, 3)
                    .background(.orange.opacity(0.2), in: Capsule())
                    .accessibilityLabel("\(summary.waiting) waiting")
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var detail: String {
        var parts = [summary.routeLabel]
        if let pingMs { parts.append("\(pingMs) ms") }
        if !summary.current && summary.asOfMs > 0 { parts.append("as of \(summary.asOfMs.msDate.ago())") }
        return parts.joined(separator: " · ")
    }
}

/// One computer: connect, rename, its key, and removing this phone.
struct HostDetailView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let summary: HostSummary
    @State private var name = ""
    @State private var confirmRemove = false
    @State private var unpairFailure: String?
    @State private var removing = false

    var body: some View {
        Form {
            Section {
                LabeledContent("Address", value: displayAddress)
                LabeledContent("Reached over", value: summary.routeLabel)
                LabeledContent("Paired", value: summary.host.pairedMs.msDate.formatted(date: .abbreviated, time: .omitted))
                if !summary.fingerprint.isEmpty {
                    LabeledContent("Key") {
                        Text(summary.fingerprint).font(.caption.monospaced()).textSelection(.enabled)
                    }
                }
            } footer: {
                if !summary.fingerprint.isEmpty {
                    Text("The connection is encrypted to this key. Settings › Hosts › Share on the computer shows the same.")
                }
            }
            Section("Name") {
                TextField("Name", text: $name)
                    .onSubmit { model.rename(summary.host, to: name) }
                    .accessibilityIdentifier("host.name")
            }
            Section {
                if summary.current {
                    Button("Measure the round trip") { model.ping() }
                    if let ms = model.pingMs {
                        LabeledContent("Round trip", value: "\(ms) ms")
                    }
                } else {
                    Button("Switch to this computer") {
                        model.connect(summary.host)
                        dismiss()
                    }
                    .accessibilityIdentifier("host.connect")
                }
            }
            Section {
                Button("Remove this phone", role: .destructive) { confirmRemove = true }
                    .disabled(removing)
                    .accessibilityIdentifier("host.remove")
            } footer: {
                Text("Removes this phone on \(summary.host.name) too, so it can’t connect again without pairing.")
            }
        }
        .navigationTitle(summary.host.name)
        .onAppear { name = summary.host.name }
        .confirmationDialog("Remove this phone from \(summary.host.name)?", isPresented: $confirmRemove, titleVisibility: .visible) {
            Button("Remove", role: .destructive) {
                removing = true
                model.unpair(summary.host) { failure in
                    removing = false
                    if let failure { unpairFailure = failure } else { dismiss() }
                }
            }
        }
        .alert("Couldn’t tell the computer", isPresented: .init(get: { unpairFailure != nil }, set: { if !$0 { unpairFailure = nil } })) {
            Button("Forget here only", role: .destructive) {
                model.forget(summary.host)
                dismiss()
            }
            Button("Keep", role: .cancel) {}
        } message: {
            Text(unpairFailure ?? "")
        }
    }

    private var displayAddress: String {
        let bare = summary.host.address.split(separator: "#").first.map(String.init) ?? summary.host.address
        return String(bare.trimmingPrefix("ws://").trimmingSuffix("/"))
    }
}

private extension Substring {
    func trimmingSuffix(_ suffix: String) -> Substring {
        hasSuffix(suffix) ? dropLast(suffix.count) : self
    }
}
