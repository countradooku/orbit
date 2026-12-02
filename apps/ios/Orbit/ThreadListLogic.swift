import Foundation
import OrbitCore

/// What the thread list shows: a search, a project, and a few switches.
struct ThreadFilter: Equatable {
    var query = ""
    var project: UInt64?
    var unreadOnly = false
    var hideSettled = false

    var isActive: Bool { project != nil || unreadOnly || hideSettled }

    /// Whether `row` (in `project`, named `projectName`) passes.
    func matches(_ row: ThreadRow, projectName: String?) -> Bool {
        if let project, row.project != project { return false }
        if unreadOnly && !row.unread { return false }
        if hideSettled && row.section == .settled { return false }
        let words = query.lowercased().split(whereSeparator: \.isWhitespace)
        guard !words.isEmpty else { return true }
        let haystack = "\(row.title) \(projectName ?? "") \(row.statusLabel)".lowercased()
        return words.allSatisfy { haystack.contains($0) }
    }

    /// The rows that pass, grouped by section in display order.
    func sections(_ rows: [ThreadRow], projects: [ProjectRow]) -> [(ThreadSection, [ThreadRow])] {
        let names = Dictionary(projects.map { ($0.id, $0.name) }, uniquingKeysWith: { a, _ in a })
        var out: [(ThreadSection, [ThreadRow])] = []
        for row in rows where matches(row, projectName: row.project.flatMap { names[$0] }) {
            if out.last?.0 == row.section {
                out[out.count - 1].1.append(row)
            } else {
                out.append((row.section, [row]))
            }
        }
        return out
    }
}

/// A snooze choice: its words and when it ends.
struct SnoozePreset: Equatable, Identifiable {
    let label: String
    let until: Date
    var id: String { label }

    /// The presets that are still ahead of `now`, as the desktop offers
    /// them: an hour, this evening, tomorrow morning, next week.
    static func presets(now: Date, calendar: Calendar = .current) -> [SnoozePreset] {
        var out = [SnoozePreset(label: "In 1 hour", until: now.addingTimeInterval(3600))]
        if let evening = calendar.date(bySettingHour: 18, minute: 0, second: 0, of: now),
           evening.timeIntervalSince(now) > 3600 {
            out.append(SnoozePreset(label: "This evening", until: evening))
        }
        if let tomorrow = calendar.date(byAdding: .day, value: 1, to: now),
           let morning = calendar.date(bySettingHour: 9, minute: 0, second: 0, of: tomorrow) {
            out.append(SnoozePreset(label: "Tomorrow morning", until: morning))
        }
        var monday = DateComponents()
        monday.weekday = 2
        monday.hour = 9
        if let next = calendar.nextDate(after: now, matching: monday, matchingPolicy: .nextTime),
           next.timeIntervalSince(now) > 36 * 3600 {
            out.append(SnoozePreset(label: "Next week", until: next))
        }
        return out
    }
}

extension UInt64 {
    /// Unix milliseconds as a date.
    var msDate: Date { Date(timeIntervalSince1970: TimeInterval(self) / 1000) }
}

extension Date {
    var unixMs: UInt64 { UInt64(max(0, timeIntervalSince1970 * 1000)) }

    /// "now", "5 min ago", "yesterday".
    func ago(from now: Date = Date()) -> String {
        if now.timeIntervalSince(self) < 60 { return "just now" }
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .short
        return formatter.localizedString(for: self, relativeTo: now)
    }
}
