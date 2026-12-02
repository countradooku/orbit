import OrbitCore
import SwiftUI

/// A thread to open from any list.
struct ThreadRoute: Hashable {
    let id: UInt64
}

enum HomeTab: Hashable {
    case inbox, threads, hosts
}

extension PairLink: @retroactive Identifiable {
    public var id: String { address + "|" + code }
}

/// Pairing until a computer is paired; then the tabs, the Inbox first.
struct RootView: View {
    @Environment(AppModel.self) private var model
    @State private var tab: HomeTab = .inbox

    var body: some View {
        @Bindable var model = model
        Group {
            if model.hosts.isEmpty && model.connection.hostId == nil {
                NavigationStack { PairView() }
            } else {
                TabView(selection: $tab) {
                    NavigationStack { InboxView().threadDestination() }
                        .tabItem { Label("Inbox", systemImage: "tray.full") }
                        .badge(model.inbox.count)
                        .tag(HomeTab.inbox)
                    NavigationStack { ThreadsView().threadDestination() }
                        .tabItem { Label("Threads", systemImage: "bubble.left.and.bubble.right") }
                        .tag(HomeTab.threads)
                    NavigationStack { HostsView() }
                        .tabItem { Label("Hosts", systemImage: "desktopcomputer") }
                        .tag(HomeTab.hosts)
                }
            }
        }
        .overlay(alignment: .bottom) { ToastView() }
        .sheet(item: $model.pendingLink) { link in
            NavigationStack { PairView(link: link) }
        }
        .onAppear { model.start() }
    }
}

/// The connection, when it isn't simply connected: what is wrong and the
/// fix, with Retry (and, when the computer removed this phone, Pair again
/// and Forget).
struct ConnectionSection: View {
    @Environment(AppModel.self) private var model
    @State private var pairing = false

    var body: some View {
        if model.connection.phase != .connected || model.fromCache {
            Section {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        Circle().fill(color).frame(width: 9, height: 9).accessibilityHidden(true)
                        Text(label).font(.subheadline.weight(.semibold))
                            .accessibilityIdentifier("connection.label")
                        Spacer()
                        if model.connection.phase == .connecting {
                            ProgressView().controlSize(.small)
                        }
                    }
                    if !model.connection.fix.isEmpty {
                        Text(model.connection.fix).font(.footnote)
                            .accessibilityIdentifier("connection.fix")
                    } else if model.fromCache {
                        Text("Showing what was there last time. Answering and changes need the connection.")
                            .font(.footnote).foregroundStyle(.secondary)
                    }
                    if !model.connection.reason.isEmpty {
                        Text(model.connection.reason).font(.caption).foregroundStyle(.secondary)
                    }
                    HStack {
                        if model.connection.problem == .removed {
                            Button("Pair again") { pairing = true }.buttonStyle(.borderedProminent)
                            if let host = model.currentHost {
                                Button("Forget", role: .destructive) { model.forget(host) }.buttonStyle(.bordered)
                            }
                        } else if model.connection.phase != .connected {
                            Button("Retry") { model.reconnectNow() }.buttonStyle(.bordered)
                        }
                    }
                }
                .accessibilityElement(children: .contain)
            }
            .sheet(isPresented: $pairing) { NavigationStack { PairView() } }
        }
    }

    private var label: String {
        let name = model.currentHost?.name ?? "the computer"
        switch model.connection.phase {
        case .connected: return "Connected to \(name)"
        case .connecting: return "Connecting to \(name)…"
        case .disconnected:
            switch model.connection.problem {
            case .removed: return "Removed on \(name)"
            case .unreachable: return "Can’t reach \(name)"
            case .updateNeeded: return "Update needed"
            case .keyChanged: return "\(name) answered with another key"
            default: return "Not connected"
            }
        case .offline: return "Offline"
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

/// The message at the bottom, with Undo when the action can be undone.
struct ToastView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        if let toast = model.toast {
            HStack(spacing: 12) {
                Text(toast.message).font(.subheadline).lineLimit(2)
                if toast.undo != nil {
                    Button("Undo") { model.undoToast() }
                        .font(.subheadline.weight(.semibold))
                        .accessibilityIdentifier("toast.undo")
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .background(.regularMaterial, in: Capsule())
            .padding(.bottom, 60)
            .transition(.move(edge: .bottom).combined(with: .opacity))
            .id(toast.id)
            .accessibilityElement(children: .combine)
        }
    }
}

extension View {
    /// Opens a thread's timeline from any list.
    func threadDestination() -> some View {
        navigationDestination(for: ThreadRoute.self) { route in
            ThreadView(id: route.id)
        }
    }
}

extension ThreadGlyph {
    var color: Color {
        switch self {
        case .permission, .needsYou: .orange
        case .failed: .red
        case .rateLimited: .yellow
        case .settingUp, .working: .blue
        case .quiet, .unverified: .gray
        case .doneUnread: .green
        case .idle: .secondary
        }
    }
}
