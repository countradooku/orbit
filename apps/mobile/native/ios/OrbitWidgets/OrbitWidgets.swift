// Orbit's widget extension: the glance widget (waiting, running, usage
// limits), the running turn's Live Activity, and the App Intents that open
// a thread or approve a request from Shortcuts and the widgets. Every value
// shown comes from Rust (OrbitPush.open); the views only lay it out, in the
// system's own styles.

import ActivityKit
import AppIntents
import OrbitPushKit
import SwiftUI
import WidgetKit

// MARK: - Glance widget

struct GlanceEntry: TimelineEntry {
    let date: Date
    let glances: [OrbitGlance]
}

struct GlanceProvider: TimelineProvider {
    func placeholder(in context: Context) -> GlanceEntry {
        GlanceEntry(date: .now, glances: [])
    }

    func getSnapshot(in context: Context, completion: @escaping (GlanceEntry) -> Void) {
        completion(GlanceEntry(date: .now, glances: OrbitPush.glances()))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<GlanceEntry>) -> Void) {
        // Pushed glances reload the timelines; no polling.
        completion(Timeline(entries: [GlanceEntry(date: .now, glances: OrbitPush.glances())], policy: .never))
    }
}

struct GlanceView: View {
    let entry: GlanceEntry

    var body: some View {
        let waiting = entry.glances.reduce(0) { $0 + Int($1.waiting) }
        let running = entry.glances.reduce(0) { $0 + Int($1.running) }
        VStack(alignment: .leading, spacing: 4) {
            Label("\(waiting) waiting", systemImage: "hand.raised")
                .font(.headline)
                .accessibilityLabel("\(waiting) requests waiting for you")
            Label("\(running) working", systemImage: "gearshape.2")
                .font(.subheadline)
                .foregroundStyle(.secondary)
            ForEach(entry.glances.flatMap(\.limits).prefix(2), id: \.label) { limit in
                Gauge(value: Double(limit.used_percent), in: 0...100) { Text(limit.label) }
                    .gaugeStyle(.accessoryLinearCapacity)
            }
        }
        .containerBackground(.fill.tertiary, for: .widget)
        .widgetURL(URL(string: "orbit://inbox"))
    }
}

struct GlanceWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "dev.orbit.glance", provider: GlanceProvider()) { GlanceView(entry: $0) }
            .configurationDisplayName("Agents")
            .description("Requests waiting for you, agents working, and usage limits.")
            .supportedFamilies([.systemSmall, .systemMedium, .accessoryRectangular])
    }
}

// MARK: - Live Activity

/// Both the attributes and the state carry only a sealed blob: the relay
/// and APNs never see a title or a step.
struct OrbitTurnAttributes: ActivityAttributes {
    struct ContentState: Codable, Hashable {
        var o: String
    }

    var o: String
}

struct TurnLiveActivity: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: OrbitTurnAttributes.self) { context in
            let view = OrbitPush.open(context.state.o)?.0.live
            HStack {
                VStack(alignment: .leading) {
                    Text(view?.title ?? "Orbit").font(.headline)
                    Text(view?.status ?? "Working").font(.subheadline).foregroundStyle(.secondary)
                }
                Spacer()
                if let view {
                    Text(Date(timeIntervalSince1970: Double(view.started_ms) / 1000), style: .timer)
                        .monospacedDigit()
                        .font(.title3)
                }
            }
            .padding()
        } dynamicIsland: { context in
            let view = OrbitPush.open(context.state.o)?.0.live
            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) { Text(view?.title ?? "Orbit").lineLimit(1) }
                DynamicIslandExpandedRegion(.trailing) {
                    if let view {
                        Text(Date(timeIntervalSince1970: Double(view.started_ms) / 1000), style: .timer).monospacedDigit()
                    }
                }
                DynamicIslandExpandedRegion(.bottom) {
                    HStack {
                        Text(view?.status ?? "Working")
                        Spacer()
                        Text(view?.queued ?? "")
                    }
                    .font(.caption)
                }
            } compactLeading: {
                Image(systemName: view?.phase == "needs_you" ? "hand.raised.fill" : "gearshape.2")
            } compactTrailing: {
                if let view {
                    Text(Date(timeIntervalSince1970: Double(view.started_ms) / 1000), style: .timer).monospacedDigit().frame(maxWidth: 44)
                }
            } minimal: {
                Image(systemName: "gearshape.2")
            }
        }
    }
}

// MARK: - App Intents

struct OpenThreadIntent: AppIntent {
    static let title: LocalizedStringResource = "Open Thread"
    static let openAppWhenRun = true

    @Parameter(title: "Host") var host: String
    @Parameter(title: "Thread") var thread: String

    /// The app opens with this intent; it reads the link left here when it
    /// comes to the front (iOS 17 has no OpenURLIntent).
    func perform() async throws -> some IntentResult {
        let host = host.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? host
        UserDefaults(suiteName: OrbitPush.appGroup)?.set("orbit://thread?host=\(host)&id=\(thread)", forKey: "open.pending")
        return .result()
    }
}

struct ApproveRequestIntent: AppIntent {
    static let title: LocalizedStringResource = "Approve Agent Request"
    /// Face ID or the passcode first.
    static let authenticationPolicy: IntentAuthenticationPolicy = .requiresAuthentication

    @Parameter(title: "Host") var host: String
    @Parameter(title: "Thread") var thread: Int
    @Parameter(title: "Request") var request: Int

    func perform() async throws -> some IntentResult & ProvidesDialog {
        guard let key = OrbitPush.hostKeys().first(where: { $0.host == host }) else {
            return .result(dialog: "This device isn’t registered with \(host).")
        }
        let sent = await OrbitPush.answer(host: key, thread: UInt64(thread), request: UInt64(request), action: "allow", reply: nil)
        return .result(dialog: sent ? "Approved." : "Couldn’t reach \(host)’s relay.")
    }
}

struct OrbitShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(intent: ApproveRequestIntent(), phrases: ["Approve the agent in \(.applicationName)"], shortTitle: "Approve", systemImageName: "checkmark.shield")
        AppShortcut(intent: OpenThreadIntent(), phrases: ["Open a thread in \(.applicationName)"], shortTitle: "Open Thread", systemImageName: "bubble.left")
    }
}

@main
struct OrbitWidgetBundle: WidgetBundle {
    var body: some Widget {
        GlanceWidget()
        TurnLiveActivity()
    }
}
