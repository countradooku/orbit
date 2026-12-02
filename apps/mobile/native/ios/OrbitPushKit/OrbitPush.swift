// Shared by Orbit's iOS extensions: the Notification Service Extension,
// the widgets and the Live Activity. A thin shim: it reads the keys the app
// stored in the shared keychain and calls Rust (crates/orbit-push-shim),
// which opens the sealed payload and decides what to show.
//
// Where things live (the app writes them; see docs/RELAY.md):
// * Keychain, access group `$(TeamID).dev.orbit.mobile.shared`, service
//   `dev.orbit.mobile.push`, one item per host: JSON {key, device, host,
//   mailbox}.
// * App Group `group.dev.orbit.mobile` defaults: `glance.<host>`, the last
//   glance JSON, for the widgets.

import Foundation
import OrbitPushC
import Security

public struct OrbitHostKey: Codable {
    /// The sealing key for this host (URL-safe base64).
    public let key: String
    /// This device's id on that host.
    public let device: String
    /// The host's name as the app shows it.
    public let host: String
    /// Where sealed answers are dropped (the relay's box for this device).
    public let mailbox: String
}

public struct OrbitShownAction: Codable {
    public let id: String
    public let label: String
    public let destructive: Bool?
    public let authenticate: Bool?
    public let text_input: Bool?
}

public struct OrbitLiveView: Codable, Hashable {
    public let title: String
    public let status: String
    public let phase: String
    public let started_ms: UInt64
    public let ended_ms: UInt64?
    public let queued: String
}

public struct OrbitGlanceThread: Codable, Hashable {
    public let thread: UInt64
    public let title: String
    public let phase: String
}

public struct OrbitGlanceLimit: Codable, Hashable {
    public let label: String
    public let used_percent: UInt8
    public let resets_ms: UInt64?
}

public struct OrbitGlance: Codable, Hashable {
    public let host: String
    public let waiting: UInt32
    public let running: UInt32
    public let threads: [OrbitGlanceThread]
    public let limits: [OrbitGlanceLimit]
    public let at_ms: UInt64
}

/// What Rust decided to show (`orbit_relay::render::Shown`).
public struct OrbitShown: Codable {
    public let kind: String
    public let title: String
    public let subtitle: String
    public let body: String
    public let category: String
    public let group: String
    public let actions: [OrbitShownAction]
    public let urgent: Bool
    public let thread: UInt64
    public let request: UInt64?
    public let open_url: String
    public let live: OrbitLiveView?
    public let glance: OrbitGlance?
}

public enum OrbitPush {
    public static let keychainService = "dev.orbit.mobile.push"
    public static let appGroup = "group.dev.orbit.mobile"

    /// Every host key the app stored.
    public static func hostKeys() -> [OrbitHostKey] {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitAll,
        ]
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let items = result as? [Data] else { return [] }
        return items.compactMap { try? JSONDecoder().decode(OrbitHostKey.self, from: $0) }
    }

    private static func take(_ ptr: UnsafeMutablePointer<CChar>?) -> String? {
        guard let ptr else { return nil }
        defer { orbit_push_free(ptr) }
        return String(cString: ptr)
    }

    /// Opens a sealed blob with whichever host's key it was sealed for.
    public static func open(_ blob: String) -> (OrbitShown, OrbitHostKey)? {
        for host in hostKeys() {
            let json = take(orbit_push_open(host.key, host.device, host.host, blob))
            if let data = json?.data(using: .utf8),
               let shown = try? JSONDecoder().decode(OrbitShown.self, from: data) {
                return (shown, host)
            }
        }
        return nil
    }

    /// Sends the answer a notification's button stands for to the host,
    /// through the device's mailbox on the relay. The system already asked
    /// for Face ID or the passcode (the action is `.authenticationRequired`).
    public static func answer(host: OrbitHostKey, thread: UInt64, request: UInt64, action: String, reply: String?) async -> Bool {
        guard let sealed = take(orbit_push_answer(host.key, host.device, thread, request, action, reply)),
              let url = URL(string: host.mailbox) else { return false }
        var post = URLRequest(url: url)
        post.httpMethod = "POST"
        post.httpBody = Data(sealed.utf8)
        post.setValue("text/plain", forHTTPHeaderField: "Content-Type")
        guard let (_, response) = try? await URLSession.shared.data(for: post) else { return false }
        return (response as? HTTPURLResponse)?.statusCode == 202
    }

    /// Keeps a glance for the widgets.
    public static func store(glance: OrbitGlance) {
        guard let data = try? JSONEncoder().encode(glance) else { return }
        UserDefaults(suiteName: appGroup)?.set(data, forKey: "glance.\(glance.host)")
    }

    /// The glances kept, one per host.
    public static func glances() -> [OrbitGlance] {
        guard let defaults = UserDefaults(suiteName: appGroup) else { return [] }
        return defaults.dictionaryRepresentation()
            .filter { $0.key.hasPrefix("glance.") }
            .compactMap { $0.value as? Data }
            .compactMap { try? JSONDecoder().decode(OrbitGlance.self, from: $0) }
    }
}
