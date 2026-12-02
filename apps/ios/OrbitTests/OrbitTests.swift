import OrbitCore
import XCTest

@testable import Orbit

@MainActor
final class AppModelTests: XCTestCase {
    private func row(_ id: UInt64, _ title: String, _ section: ThreadSection, updated: UInt64) -> ThreadRow {
        ThreadRow(
            id: id, project: nil, title: title, section: section, glyph: .idle, statusLabel: "Idle",
            unread: false, pinned: false, pending: 0, queued: 0, updatedMs: updated, parent: nil
        )
    }

    func testDiffsKeepTheListInDisplayOrder() {
        let model = AppModel()
        model.apply(ThreadListDiff(
            reset: true,
            upserted: [row(1, "Old", .active, updated: 1), row(2, "New", .active, updated: 5)],
            removed: [], projects: [], fromCache: true
        ))
        XCTAssertEqual(model.threads.map(\.title), ["New", "Old"])
        XCTAssertTrue(model.fromCache)

        // An approval moves a thread to the top; a removal drops one.
        model.apply(ThreadListDiff(
            reset: false,
            upserted: [row(1, "Old", .needsYou, updated: 1)],
            removed: [2], projects: nil, fromCache: false
        ))
        XCTAssertEqual(model.threads.map(\.title), ["Old"])
        XCTAssertEqual(model.threads.first?.section, .needsYou)
        XCTAssertFalse(model.fromCache)
    }

    func testTheCoreReadsPairingLinksAndRefusesBadInput() throws {
        let link = parsePairLink(text: "orbit://pair?host=ws%3A%2F%2F10.0.0.2%3A7840%2F&code=ABCD-EFGH")
        XCTAssertEqual(link?.address, "ws://10.0.0.2:7840/")
        XCTAssertEqual(link?.code, "ABCD-EFGH")
        XCTAssertNil(parsePairLink(text: "https://example.com"))
        XCTAssertEqual(newCacheKey().count, 32)

        // A core on a scratch folder starts with no hosts, and refuses a bad
        // code before it sends anything.
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let model = AppModel(dataDirectory: dir, key: newCacheKey())
        XCTAssertTrue(model.hosts.isEmpty)
        XCTAssertNil(model.errorMessage)
        let core = try OrbitCore(dataDir: dir.appendingPathComponent("b").path, cacheKey: newCacheKey(), observer: CoreBridge())
        XCTAssertThrowsError(try core.addHost(address: "https://box", token: "t", name: "")) { error in
            XCTAssertTrue(describe(error).contains("ws://"))
        }
        let host = try core.addHost(address: "10.0.0.2", token: "t", name: "Desk")
        XCTAssertEqual(host.address, "ws://10.0.0.2:7840/")
        XCTAssertEqual(core.hosts().map(\.name), ["Desk"])
    }
}
