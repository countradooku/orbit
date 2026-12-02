import OrbitCore
import SwiftUI

struct RootView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        NavigationStack {
            Group {
                if model.connection.hostId == nil && model.hosts.isEmpty {
                    PairView()
                } else {
                    ConnectedView()
                }
            }
        }
        .onAppear { model.start() }
    }
}

/// Pairing: the address (or a pasted `orbit://pair` link) and the code the
/// host shows in Settings › Hosts › Share.
struct PairView: View {
    @Environment(AppModel.self) private var model
    @State private var address = ""
    @State private var code = ""

    var body: some View {
        Form {
            Section {
                TextField("Address or pairing link", text: $address)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .accessibilityIdentifier("pair.address")
                TextField("Code, like ABCD-EFGH", text: $code)
                    .textInputAutocapitalization(.characters)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("pair.code")
            } header: {
                Text("Pair with a computer")
            } footer: {
                Text("On the computer, open Orbit › Settings › Hosts › Share this computer, then type its address and code here.")
            }
            if let digits = model.pairingDigits {
                Section("Check the computer shows the same number") {
                    Text(digits)
                        .font(.largeTitle.monospacedDigit())
                        .frame(maxWidth: .infinity)
                        .accessibilityIdentifier("pair.digits")
                }
            }
            if let error = model.errorMessage {
                Section {
                    Text(error).foregroundStyle(.red)
                }
            }
            Section {
                Button {
                    model.pair(addressOrLink: address, code: code, deviceName: UIDevice.current.name)
                } label: {
                    if model.isPairing {
                        HStack {
                            ProgressView()
                            Text("Waiting for the computer…")
                        }
                    } else {
                        Text("Pair")
                    }
                }
                .disabled(model.isPairing || address.trimmingCharacters(in: .whitespaces).isEmpty)
                .accessibilityIdentifier("pair.submit")
            }
        }
        .navigationTitle("Orbit")
    }
}

/// The placeholder home until M2: the connection and the thread list.
struct ConnectedView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        List {
            Section {
                ConnectionRow()
            }
            ForEach(sections, id: \.0) { section, rows in
                Section(section.title) {
                    ForEach(rows, id: \.id) { row in
                        ThreadCell(row: row)
                    }
                }
            }
            if model.threads.isEmpty {
                Text("No threads on this computer yet.")
                    .foregroundStyle(.secondary)
            }
        }
        .navigationTitle(model.currentHost?.name ?? "Orbit")
        .refreshable { model.reconnectNow() }
    }

    private var sections: [(ThreadSection, [ThreadRow])] {
        var out: [(ThreadSection, [ThreadRow])] = []
        for row in model.threads {
            if out.last?.0 == row.section {
                out[out.count - 1].1.append(row)
            } else {
                out.append((row.section, [row]))
            }
        }
        return out
    }
}

struct ConnectionRow: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        HStack(spacing: 12) {
            Circle()
                .fill(color)
                .frame(width: 10, height: 10)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(label).font(.headline)
                    .accessibilityIdentifier("connection.label")
                if !model.connection.reason.isEmpty {
                    Text(model.connection.reason).font(.footnote).foregroundStyle(.secondary)
                } else if model.fromCache {
                    Text("Showing the last-known state").font(.footnote).foregroundStyle(.secondary)
                } else if let ms = model.pingMs {
                    Text("\(ms) ms round trip").font(.footnote).foregroundStyle(.secondary)
                }
            }
            Spacer()
            if model.connection.phase == .connected {
                Button("Ping") { model.ping() }
                    .buttonStyle(.bordered)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var label: String {
        switch model.connection.phase {
        case .connected: "Connected"
        case .connecting: "Connecting…"
        case .disconnected: "Not connected"
        case .offline: "Offline"
        }
    }

    private var color: Color {
        switch model.connection.phase {
        case .connected: .green
        case .connecting: .orange
        case .disconnected: .red
        case .offline: .gray
        }
    }
}

struct ThreadCell: View {
    let row: ThreadRow

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(row.title).font(.body.weight(row.unread ? .semibold : .regular))
                if row.pending > 0 {
                    Spacer()
                    Text("\(row.pending)")
                        .font(.caption.weight(.bold))
                        .padding(.horizontal, 6)
                        .background(.orange.opacity(0.2), in: Capsule())
                }
            }
            Text(row.statusLabel).font(.footnote).foregroundStyle(.secondary)
        }
        .accessibilityElement(children: .combine)
    }
}
