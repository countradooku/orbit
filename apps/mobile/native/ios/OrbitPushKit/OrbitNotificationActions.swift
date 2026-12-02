// The notification categories and what their buttons do. The buttons that
// answer an agent are `.authenticationRequired`: iOS asks for Face ID or the
// passcode before the app gets the response. Rust decides each button's
// label and answer; this file only registers and forwards.

import Foundation
import UserNotifications

public enum OrbitNotificationActions {
    /// Registers the categories the Notification Service Extension assigns.
    /// Question buttons are filled in per notification by the extension
    /// (their labels are the agent's options), so `orbit.question` starts
    /// with four placeholders the extension relabels.
    public static func register() {
        let auth: UNNotificationActionOptions = [.authenticationRequired]
        let allow = UNNotificationAction(identifier: "allow", title: "Allow", options: auth)
        let deny = UNNotificationAction(identifier: "deny", title: "Deny", options: auth.union(.destructive))
        let reply = UNTextInputNotificationAction(identifier: "reply", title: "Reply", options: auth, textInputButtonTitle: "Send", textInputPlaceholder: "Answer")
        let options = (0..<4).map { UNNotificationAction(identifier: "option:\($0)", title: "Option \($0 + 1)", options: auth) }
        UNUserNotificationCenter.current().setNotificationCategories([
            UNNotificationCategory(identifier: "orbit.approval", actions: [allow, deny], intentIdentifiers: []),
            UNNotificationCategory(identifier: "orbit.question", actions: options, intentIdentifiers: []),
            UNNotificationCategory(identifier: "orbit.input", actions: [reply], intentIdentifiers: []),
            UNNotificationCategory(identifier: "orbit.finished", actions: [], intentIdentifiers: []),
            UNNotificationCategory(identifier: "orbit.failed", actions: [], intentIdentifiers: []),
        ])
    }

    /// A question's own buttons: a category per notification, named after
    /// its request, with the options Rust listed.
    public static func category(for shown: OrbitShown) -> String {
        guard shown.category == "orbit.question", let request = shown.request else { return shown.category }
        let id = "orbit.question.\(request)"
        let actions = shown.actions.map { action -> UNNotificationAction in
            var options: UNNotificationActionOptions = (action.authenticate ?? true) ? [.authenticationRequired] : []
            if action.destructive ?? false { options.insert(.destructive) }
            return UNNotificationAction(identifier: action.id, title: action.label, options: options)
        }
        let center = UNUserNotificationCenter.current()
        let semaphore = DispatchSemaphore(value: 0)
        center.getNotificationCategories { existing in
            var all = existing.filter { !$0.identifier.hasPrefix("orbit.question.") || $0.identifier == id }
            all.insert(UNNotificationCategory(identifier: id, actions: actions, intentIdentifiers: []))
            center.setNotificationCategories(all)
            semaphore.signal()
        }
        _ = semaphore.wait(timeout: .now() + 1)
        return id
    }

    /// Forwards a pressed button to the host. Called by the app's
    /// notification delegate with the response iOS delivered (already
    /// authenticated). Returns false when there was nothing to send or it
    /// could not be sent (the app then opens the thread instead).
    public static func handle(_ response: UNNotificationResponse) async -> Bool {
        let info = response.notification.request.content.userInfo
        guard let blob = info["o"] as? String,
              let (shown, host) = OrbitPush.open(blob),
              let request = shown.request else { return false }
        let reply = (response as? UNTextInputNotificationResponse)?.userText
        return await OrbitPush.answer(host: host, thread: shown.thread, request: request, action: response.actionIdentifier, reply: reply)
    }
}
