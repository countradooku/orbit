import OrbitCore
import XCTest

@testable import Orbit

@MainActor
final class AppModelTests: XCTestCase {
    private func row(
        _ id: UInt64, _ title: String, _ section: ThreadSection, updated: UInt64,
        project: UInt64? = nil, unread: Bool = false
    ) -> ThreadRow {
        ThreadRow(
            id: id, project: project, title: title, section: section, glyph: .idle, statusLabel: "Idle",
            unread: unread, pinned: false, pending: 0, queued: 0, updatedMs: updated, parent: nil, snoozedUntil: nil
        )
    }

    private func scratch() -> URL {
        FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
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
        // address before it sends anything.
        let dir = scratch()
        let model = AppModel(dataDirectory: dir, key: newCacheKey())
        XCTAssertTrue(model.hosts.isEmpty)
        XCTAssertNil(model.errorMessage)
        let core = try OrbitCore(dataDir: dir.appendingPathComponent("b").path, cacheKey: newCacheKey())
        XCTAssertThrowsError(try core.addHost(address: "https://box", token: "t", name: "")) { error in
            XCTAssertEqual((error as? MobileError)?.kind, .invalid)
            XCTAssertTrue(describe(error).contains("ws://"))
        }
        let host = try core.addHost(address: "10.0.0.2", token: "t", name: "Desk")
        XCTAssertEqual(host.address, "ws://10.0.0.2:7840/")
        XCTAssertEqual(core.hosts().map(\.name), ["Desk"])
        XCTAssertEqual(hostRoute(address: host.address), .localNetwork)
    }

    /// The BoltFFI streams: each starts with the current state, and the
    /// cached thread list arrives as a reset when a host is selected.
    func testStreamsStartWithTheCurrentStateAndFollowTheCore() async throws {
        let core = try OrbitCore(dataDir: scratch().path, cacheKey: newCacheKey())
        var connection = core.connectionUpdates().makeAsyncIterator()
        let first = await connection.next()
        XCTAssertEqual(first?.phase, .offline)
        XCTAssertNil(first?.hostId)

        var inbox = core.inboxUpdates().makeAsyncIterator()
        let items = await inbox.next()
        XCTAssertEqual(items?.items, [])

        // Connecting to a host nobody answers at: the stream follows.
        let host = try core.addHost(address: "127.0.0.1:9", token: "t", name: "Nowhere")
        try core.connect(hostId: host.id)
        var seen: [ConnectionPhase] = []
        while let state = await connection.next() {
            XCTAssertEqual(state.hostId, host.id)
            seen.append(state.phase)
            if state.phase == .disconnected {
                XCTAssertNotEqual(state.problem, .none)
                XCTAssertFalse(state.fix.isEmpty)
                break
            }
        }
        XCTAssertTrue(seen.contains(.disconnected), "\(seen)")

        // A late subscriber hears the list as it is now (empty, from no cache).
        var threads = core.threadUpdates().makeAsyncIterator()
        let list = await threads.next()
        XCTAssertEqual(list?.reset, true)
        XCTAssertEqual(list?.upserted, [])
        core.disconnect()
    }

    func testTheFilterSearchesAndGroupsBySection() {
        let rows = [
            row(1, "Fix the parser", .needsYou, updated: 3, project: 7, unread: true),
            row(2, "Write docs", .active, updated: 2),
            row(3, "Old idea", .settled, updated: 1, project: 7),
        ]
        let projects = [ProjectRow(id: 7, name: "orbit", path: "/src/orbit")]
        var filter = ThreadFilter()
        XCTAssertEqual(filter.sections(rows, projects: projects).map(\.0), [.needsYou, .active, .settled])
        filter.query = "ORBIT"
        XCTAssertEqual(filter.sections(rows, projects: projects).flatMap(\.1).map(\.id), [1, 3])
        filter.query = ""
        filter.hideSettled = true
        filter.unreadOnly = true
        XCTAssertEqual(filter.sections(rows, projects: projects).flatMap(\.1).map(\.id), [1])
        XCTAssertTrue(filter.isActive)
    }

    func testSnoozePresetsAreAllAhead() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        let now = Date(timeIntervalSince1970: 1_700_000_000) // a Tuesday, 22:13 UTC
        let presets = SnoozePreset.presets(now: now, calendar: calendar)
        XCTAssertEqual(presets.first?.label, "In 1 hour")
        XCTAssertFalse(presets.contains { $0.label == "This evening" }, "the evening has passed")
        XCTAssertTrue(presets.allSatisfy { $0.until > now })
    }
}

@MainActor
final class TimelineModelTests: XCTestCase {
    private func row(_ id: UInt64, _ text: String, attempt: UInt32 = 0, fold: String = "") -> TimelineRow {
        TimelineRow(
            id: id, turn: 1, kind: .assistant, status: .done, title: "", text: text, exitCode: nil,
            awaiting: false, attempt: attempt, fold: fold, hidden: false, detail: "", request: nil
        )
    }

    func testChangesInsertAndUpdateOnlyTheirRows() {
        let model = TimelineModel(thread: 1, core: nil)
        model.reset(ids: [10, 11])
        model.fill([row(10, "a"), row(11, "b")], from: 0)
        let kept = model.box(10)
        model.apply(TimelineDiff(thread: 1, reset: false, total: 3, hasEarlier: false, changes: [
            RowChange(kind: .inserted, index: 2, row: row(12, "c")),
            RowChange(kind: .updated, index: 1, row: row(11, "b!")),
        ], fromCache: false))
        XCTAssertEqual(model.ids, [10, 11, 12])
        XCTAssertEqual(model.box(11).row?.text, "b!")
        XCTAssertTrue(model.box(10) === kept, "untouched rows keep their box")
        XCTAssertEqual(model.loadedCount, 3)
        model.apply(TimelineDiff(thread: 1, reset: false, total: 2, hasEarlier: false, changes: [
            RowChange(kind: .removed, index: 0, row: nil),
        ], fromCache: false))
        XCTAssertEqual(model.ids, [11, 12])
    }

    func testFoldsHideSupersededAttemptsUntilOpened() {
        let model = TimelineModel(thread: 1, core: nil)
        let first = row(1, "tried", attempt: 1, fold: "Attempt 1 failed: timeout")
        let second = row(2, "more", attempt: 1)
        let latest = row(3, "done")
        let key = AttemptKey(turn: 1, attempt: 1)
        XCTAssertEqual(first.shape(in: model), .fold(key, "Attempt 1 failed: timeout", open: false))
        XCTAssertEqual(second.shape(in: model), .hidden)
        XCTAssertEqual(latest.shape(in: model), .row)
        model.toggle(key)
        XCTAssertEqual(second.shape(in: model), .row)
    }

    func testMarkdownIsParsedOncePerText() {
        let model = TimelineModel(thread: 1, core: nil)
        let blocks = model.blocks(for: row(1, "# Title\n\n```rust\nfn main() {}\n```"))
        XCTAssertEqual(blocks.map(\.kind), [.heading, .code])
        XCTAssertEqual(blocks[1].tokens.map(\.text).joined(), "fn main() {}")
        XCTAssertTrue(blocks[1].tokens.contains { $0.kind == .keyword })
    }
}
