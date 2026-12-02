// The Notification Service Extension: the relay delivers a placeholder
// ("An agent needs your attention") with the sealed notice in `o`; this
// opens it on the device with the host's key and shows what Rust decided.
// A payload no stored key opens keeps the placeholder.

import OrbitPushKit
import UserNotifications

final class NotificationService: UNNotificationServiceExtension {
    private var handler: ((UNNotificationContent) -> Void)?
    private var fallback: UNMutableNotificationContent?

    override func didReceive(_ request: UNNotificationRequest, withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void) {
        handler = contentHandler
        let content = (request.content.mutableCopy() as? UNMutableNotificationContent) ?? UNMutableNotificationContent()
        fallback = content
        guard let blob = content.userInfo["o"] as? String, let (shown, _) = OrbitPush.open(blob) else {
            contentHandler(content)
            return
        }
        if let glance = shown.glance {
            OrbitPush.store(glance: glance)
        }
        content.title = shown.title
        content.subtitle = shown.subtitle
        content.body = shown.body
        content.threadIdentifier = shown.group
        content.categoryIdentifier = OrbitNotificationActions.category(for: shown)
        content.interruptionLevel = shown.urgent ? .timeSensitive : .active
        content.userInfo["url"] = shown.open_url
        contentHandler(content)
    }

    override func serviceExtensionTimeWillExpire() {
        if let handler, let fallback {
            handler(fallback)
        }
    }
}
