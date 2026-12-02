import Foundation
import Observation
import OrbitCore

/// One open thread's timeline, windowed: the app holds every row's id (cheap,
/// and stable keys for the list) but reads rows from the core only as their
/// cells appear, a page at a time. Each row lives in its own observable box,
/// so a streamed update redraws that one cell, never the whole thread
/// (T3 #40791 re-renders the whole screen on every change).
@MainActor
@Observable
final class TimelineModel {
    /// Rows read per page.
    static let page = 40

    let thread: UInt64
    private(set) var ids: [UInt64] = []
    private(set) var hasEarlier = false
    private(set) var fromCache = false
    /// Folds the reader opened: a superseded attempt, by turn and number.
    private(set) var openAttempts: Set<AttemptKey> = []

    @ObservationIgnored private let core: OrbitCore?
    @ObservationIgnored private var boxes: [UInt64: RowBox] = [:]
    @ObservationIgnored private var loadingEarlier = false
    @ObservationIgnored private var markdown: [UInt64: (String, [MdBlock])] = [:]

    init(thread: UInt64, core: OrbitCore?) {
        self.thread = thread
        self.core = core
        core?.openTimeline(thread: thread)
    }

    /// The box for row `id` (its row is read when its cell appears).
    func box(_ id: UInt64) -> RowBox {
        if let box = boxes[id] { return box }
        let made = RowBox(id: id)
        boxes[id] = made
        return made
    }

    /// A cell appeared: read its page if its row isn't read yet (or was
    /// read before a reset).
    func ensureLoaded(_ id: UInt64) {
        guard let box = boxes[id], box.row == nil || box.stale, let index = ids.firstIndex(of: id) else { return }
        load(around: index)
    }

    /// How many rows are read now (for tests and the memory budget).
    var loadedCount: Int { boxes.values.filter { $0.row != nil }.count }

    /// Reads the page holding `index` from the core.
    private func load(around index: Int) {
        guard let core else { return }
        let start = max(0, index - TimelineModel.page / 4)
        let rows = core.timelineRows(thread: thread, start: UInt32(start), count: UInt32(TimelineModel.page))
        fill(rows, from: start)
    }

    /// Puts rows read from the core into their boxes (test hook too).
    func fill(_ rows: [TimelineRow], from start: Int) {
        for (offset, row) in rows.enumerated() {
            let index = start + offset
            guard index < ids.count, ids[index] == row.id else { continue }
            let box = boxes[row.id] ?? RowBox(id: row.id)
            boxes[row.id] = box
            box.row = row
        }
    }

    func apply(_ diff: TimelineDiff) {
        fromCache = diff.fromCache
        hasEarlier = diff.hasEarlier
        if diff.reset {
            loadingEarlier = false
            reset(ids: core?.timelineIds(thread: thread) ?? [])
            // The newest rows are the ones on screen: read them now so the
            // cells there don't wait to reappear.
            if !ids.isEmpty { load(around: ids.count - 1) }
            return
        }
        for change in diff.changes {
            let index = Int(change.index)
            switch change.kind {
            case .inserted:
                guard let row = change.row, index <= ids.count else { continue }
                ids.insert(row.id, at: index)
                let box = boxes[row.id] ?? RowBox(id: row.id)
                boxes[row.id] = box
                box.row = row
            case .updated:
                guard let row = change.row, index < ids.count else { continue }
                if ids[index] != row.id { ids[index] = row.id }
                let box = boxes[row.id] ?? RowBox(id: row.id)
                boxes[row.id] = box
                box.row = row
            case .removed:
                guard index < ids.count else { continue }
                boxes[ids.remove(at: index)] = nil
            }
        }
    }

    /// A reset: new ids; rows are read again as they show. Boxes of rows
    /// still there are kept (with their old row until re-read), so cells
    /// on screen don't flash.
    func reset(ids: [UInt64]) {
        let keep = Set(ids)
        boxes = boxes.filter { keep.contains($0.key) }
        for box in boxes.values { box.stale = true }
        self.ids = ids
    }

    /// The reader reached the top: page in earlier turns.
    func loadEarlier() {
        guard hasEarlier, !loadingEarlier else { return }
        loadingEarlier = true
        core?.loadEarlier(thread: thread)
    }

    func isOpen(_ key: AttemptKey) -> Bool { openAttempts.contains(key) }

    func toggle(_ key: AttemptKey) {
        if openAttempts.contains(key) { openAttempts.remove(key) } else { openAttempts.insert(key) }
    }

    /// A row's Markdown, parsed once per text.
    func blocks(for row: TimelineRow) -> [MdBlock] {
        if let (text, blocks) = markdown[row.id], text == row.text { return blocks }
        let blocks = parseMarkdown(text: row.text)
        markdown[row.id] = (row.text, blocks)
        return blocks
    }
}

/// A superseded attempt of a turn.
struct AttemptKey: Hashable {
    let turn: UInt32
    let attempt: UInt32
}

/// One row's cell state; only its own cell observes it.
@MainActor
@Observable
final class RowBox: Identifiable {
    let id: UInt64
    var row: TimelineRow? {
        didSet { stale = false }
    }
    /// Read before a reset; re-read when it next shows.
    @ObservationIgnored var stale = false

    init(id: UInt64) {
        self.id = id
    }
}

/// How a row shows, given the folds the reader opened.
enum RowShape: Equatable {
    case hidden
    /// The line of a superseded attempt.
    case fold(AttemptKey, String, open: Bool)
    case row
}

extension TimelineRow {
    @MainActor
    func shape(in model: TimelineModel) -> RowShape {
        if hidden { return .hidden }
        guard attempt > 0 else { return .row }
        let key = AttemptKey(turn: turn, attempt: attempt)
        if !fold.isEmpty { return .fold(key, fold, open: model.isOpen(key)) }
        return model.isOpen(key) ? .row : .hidden
    }
}
