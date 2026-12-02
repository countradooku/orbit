import Foundation
import Observation
import OrbitCore
import UIKit

/// The app's state, fed by the Rust core's diffs. Views read it; only the
/// core's observer callbacks and the user's actions change it.
@MainActor
@Observable
final class AppModel {
    private(set) var hosts: [HostInfo] = []
    private(set) var summaries: [HostSummary] = []
    private(set) var connection = ConnectionState(hostId: nil, phase: .offline, reason: "", problem: .none, fix: "")
    private(set) var projects: [ProjectRow] = []
    /// In display order: by section, then newest first.
    private(set) var threads: [ThreadRow] = []
    private(set) var fromCache = false
    private(set) var pingMs: UInt64?
    /// Every unanswered request across the host's threads, oldest first.
    private(set) var inbox: [InboxItem] = []
    /// Requests answered here and not yet gone from the host's list.
    private(set) var answering: Set<UInt64> = []

    /// The six digits to compare with the host's screen while pairing.
    var pairingDigits: String?
    var isPairing = false
    var errorMessage: String?
    /// A pairing link opened from outside (a scanned QR code), waiting for
    /// the user to confirm it.
    var pendingLink: PairLink?
    /// A short message at the bottom (a failed action), and the last undo.
    var toast: Toast?

    @ObservationIgnored private(set) var core: OrbitCore?
    @ObservationIgnored private var rows: [UInt64: ThreadRow] = [:]
    @ObservationIgnored private var timelines: [UInt64: TimelineModel] = [:]
    @ObservationIgnored private var toastTask: Task<Void, Never>?

    init(dataDirectory: URL, key: Data) {
        do {
            let bridge = CoreBridge()
            core = try OrbitCore(dataDir: dataDirectory.path, cacheKey: key, observer: bridge)
            bridge.model = self
            refreshHosts()
        } catch {
            errorMessage = describe(error)
        }
    }

    /// A model with no core, for previews and tests of the diff logic.
    init() {}

    var currentHost: HostInfo? {
        hosts.first { $0.id == connection.hostId }
    }

    var isConnected: Bool { connection.phase == .connected }

    func project(_ id: UInt64?) -> ProjectRow? {
        guard let id else { return nil }
        return projects.first { $0.id == id }
    }

    func thread(_ id: UInt64) -> ThreadRow? { rows[id] }

    // MARK: Hosts

    /// Connects to the most recently used host, if there is one.
    func start() {
        #if DEBUG
        // `-OrbitPairLink orbit://pair?…` on the launch command line pairs
        // at once (simulator and emulator runs; see docs/MOBILE.md).
        if hosts.isEmpty, let link = UserDefaults.standard.string(forKey: "OrbitPairLink") {
            pair(addressOrLink: link, code: "", deviceName: UIDevice.current.name)
            return
        }
        #endif
        if let host = hosts.first, connection.hostId == nil {
            connect(host)
        }
    }

    func refreshHosts() {
        hosts = core?.hosts() ?? []
        summaries = core?.hostSummaries() ?? []
    }

    func connect(_ host: HostInfo) {
        do {
            timelines.removeAll()
            try core?.connect(hostId: host.id)
        } catch {
            errorMessage = describe(error)
        }
        refreshHosts()
    }

    /// An `orbit://pair` link opened from outside: shown for the user to
    /// confirm, never paired on its own (a link could name any computer).
    func open(url: URL) {
        guard let link = parsePairLink(text: url.absoluteString) else {
            errorMessage = "That link isn’t an Orbit pairing link."
            return
        }
        pendingLink = link
    }

    /// Pairs off the main thread (it waits for the person at the host),
    /// then connects.
    func pair(addressOrLink: String, code: String, deviceName: String, then done: (@MainActor (Bool) -> Void)? = nil) {
        guard let core else { return }
        isPairing = true
        pairingDigits = nil
        errorMessage = nil
        let listener = DigitsListener(model: self)
        Task.detached {
            let result: Result<HostInfo, Error>
            do {
                result = .success(try core.pair(addressOrLink: addressOrLink, code: code, deviceName: deviceName, listener: listener))
            } catch {
                result = .failure(error)
            }
            await MainActor.run {
                self.isPairing = false
                self.pairingDigits = nil
                switch result {
                case .success(let host):
                    self.pendingLink = nil
                    self.refreshHosts()
                    self.connect(host)
                    done?(true)
                case .failure(let error):
                    self.errorMessage = describe(error)
                    done?(false)
                }
            }
        }
    }

    func ping() {
        guard let core else { return }
        Task.detached {
            let ms = try? core.ping()
            await MainActor.run { self.pingMs = ms }
        }
    }

    func rename(_ host: HostInfo, to name: String) {
        try? core?.renameHost(hostId: host.id, name: name)
        refreshHosts()
    }

    /// Removes this phone on the computer too, then forgets the computer
    /// here. `done` gets the error when the computer couldn't be told.
    func unpair(_ host: HostInfo, done: @escaping @MainActor (String?) -> Void) {
        guard let core else { return }
        Task.detached {
            var failure: String?
            do {
                try core.unpairHost(hostId: host.id)
            } catch {
                failure = describe(error)
            }
            await MainActor.run {
                if failure == nil { self.forgotten(host) }
                done(failure)
            }
        }
    }

    /// Forgets a computer on this phone only.
    func forget(_ host: HostInfo) {
        try? core?.removeHost(hostId: host.id)
        forgotten(host)
    }

    private func forgotten(_ host: HostInfo) {
        if connection.hostId == host.id || connection.hostId == nil {
            rows = [:]
            threads = []
            inbox = []
            timelines.removeAll()
        }
        refreshHosts()
    }

    func suspend() { core?.suspend() }
    func resume() { core?.resume() }
    func reconnectNow() { core?.reconnectNow() }

    // MARK: Threads

    /// Pins, settles, snoozes or archives a thread, with Undo.
    func act(_ row: ThreadRow, _ action: ThreadAction, done label: String) {
        guard let undo = core?.act(thread: row.id, action: action) else { return }
        show(Toast(message: label, undo: { [weak self] in _ = self?.core?.act(thread: row.id, action: undo) }))
    }

    func timeline(for thread: UInt64) -> TimelineModel {
        if let model = timelines[thread] { return model }
        let model = TimelineModel(thread: thread, core: core)
        timelines[thread] = model
        return model
    }

    func closeTimeline(_ thread: UInt64) {
        guard timelines.removeValue(forKey: thread) != nil else { return }
        core?.closeTimeline(thread: thread)
    }

    // MARK: Requests

    func answer(_ card: RequestCard, _ answer: Answer) {
        answering.insert(card.request)
        core?.answer(thread: card.thread, request: card.request, answer: answer)
    }

    // MARK: Toasts

    func show(_ toast: Toast) {
        self.toast = toast
        toastTask?.cancel()
        toastTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(toast.undo == nil ? 4 : 6))
            guard !Task.isCancelled else { return }
            self?.toast = nil
        }
    }

    func undoToast() {
        toast?.undo?()
        toast = nil
    }

    // MARK: Updates from the core

    func apply(_ state: ConnectionState) {
        connection = state
        if state.phase == .connected {
            refreshHosts()
        }
    }

    func apply(_ diff: ThreadListDiff) {
        if diff.reset {
            rows = [:]
        }
        for id in diff.removed {
            rows[id] = nil
        }
        for row in diff.upserted {
            rows[row.id] = row
        }
        if let projects = diff.projects {
            self.projects = projects
        }
        fromCache = diff.fromCache
        threads = rows.values.sorted(by: AppModel.displayOrder)
        summaries = core?.hostSummaries() ?? summaries
    }

    func apply(inbox items: [InboxItem]) {
        inbox = items
        let open = Set(items.map(\.card.request))
        answering = answering.intersection(open)
    }

    func apply(_ diff: TimelineDiff) {
        timelines[diff.thread]?.apply(diff)
    }

    func notice(_ message: String) {
        show(Toast(message: message, undo: nil))
    }

    nonisolated static func displayOrder(_ a: ThreadRow, _ b: ThreadRow) -> Bool {
        if a.section != b.section { return a.section.rank < b.section.rank }
        if a.updatedMs != b.updatedMs { return a.updatedMs > b.updatedMs }
        return a.id > b.id
    }
}

/// A message at the bottom of the screen, with an optional Undo.
struct Toast: Identifiable {
    let id = UUID()
    let message: String
    let undo: (@MainActor () -> Void)?
}

extension ThreadSection {
    /// Most urgent first, as the core orders them.
    var rank: Int {
        switch self {
        case .needsYou: 0
        case .working: 1
        case .pinned: 2
        case .active: 3
        case .snoozed: 4
        case .settled: 5
        }
    }

    var title: String {
        switch self {
        case .needsYou: "Needs you"
        case .working: "Working"
        case .pinned: "Pinned"
        case .active: "Active"
        case .snoozed: "Snoozed"
        case .settled: "Settled"
        }
    }
}

/// The words for a core error.
func describe(_ error: Error) -> String {
    guard let error = error as? MobileError else { return error.localizedDescription }
    switch error {
    case .Invalid(let message), .Host(let message), .Storage(let message), .UnknownHost(let message),
         .WrongThread(let message):
        return message
    }
}

/// Hands the core's callbacks to the model on the main thread, in order.
final class CoreBridge: CoreObserver, @unchecked Sendable {
    weak var model: AppModel?

    func connectionChanged(state: ConnectionState) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.model?.apply(state) } }
    }

    func threadsChanged(diff: ThreadListDiff) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.model?.apply(diff) } }
    }

    func timelineChanged(diff: TimelineDiff) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.model?.apply(diff) } }
    }

    func inboxChanged(items: [InboxItem]) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.model?.apply(inbox: items) } }
    }

    func notice(message: String) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.model?.notice(message) } }
    }
}

final class DigitsListener: PairingListener, @unchecked Sendable {
    private weak var model: AppModel?

    init(model: AppModel) {
        self.model = model
    }

    func verify(digits: String) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.model?.pairingDigits = digits } }
    }
}
