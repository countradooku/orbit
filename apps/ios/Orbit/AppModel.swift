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
    private(set) var connection = ConnectionState(hostId: nil, phase: .offline, reason: "")
    private(set) var projects: [ProjectRow] = []
    /// In display order: by section, then newest first.
    private(set) var threads: [ThreadRow] = []
    private(set) var fromCache = false
    private(set) var pingMs: UInt64?

    /// The six digits to compare with the host's screen while pairing.
    var pairingDigits: String?
    var isPairing = false
    var errorMessage: String?

    @ObservationIgnored private var core: OrbitCore?
    @ObservationIgnored private var rows: [UInt64: ThreadRow] = [:]

    init(dataDirectory: URL, key: Data) {
        do {
            let bridge = CoreBridge()
            core = try OrbitCore(dataDir: dataDirectory.path, cacheKey: key, observer: bridge)
            bridge.model = self
            hosts = core?.hosts() ?? []
        } catch {
            errorMessage = describe(error)
        }
    }

    /// A model with no core, for previews and tests of the diff logic.
    init() {}

    var currentHost: HostInfo? {
        hosts.first { $0.id == connection.hostId }
    }

    // MARK: Actions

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

    func connect(_ host: HostInfo) {
        do {
            try core?.connect(hostId: host.id)
        } catch {
            errorMessage = describe(error)
        }
    }

    /// Pairs off the main thread (it waits for the person at the host),
    /// then connects.
    func pair(addressOrLink: String, code: String, deviceName: String) {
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
                    self.hosts = core.hosts()
                    self.connect(host)
                case .failure(let error):
                    self.errorMessage = describe(error)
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

    func removeCurrentHost() {
        guard let id = connection.hostId else { return }
        try? core?.removeHost(hostId: id)
        hosts = core?.hosts() ?? []
        rows = [:]
        threads = []
    }

    func suspend() { core?.suspend() }
    func resume() { core?.resume() }
    func reconnectNow() { core?.reconnectNow() }

    // MARK: Updates from the core

    func apply(_ state: ConnectionState) {
        connection = state
        if state.phase == .connected, let core {
            hosts = core.hosts()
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
    }

    nonisolated static func displayOrder(_ a: ThreadRow, _ b: ThreadRow) -> Bool {
        if a.section != b.section { return a.section.rank < b.section.rank }
        if a.updatedMs != b.updatedMs { return a.updatedMs > b.updatedMs }
        return a.id > b.id
    }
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
    case .Invalid(let message), .Host(let message), .Storage(let message): return message
    case .UnknownHost: return "That host is no longer paired."
    case .WrongThread: return "Internal error: a blocking call on the core's thread."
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
        // The timeline screen comes with M2.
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
