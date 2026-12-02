import Foundation
import Security

/// The cache key lives in the Keychain, readable only while this device is
/// unlocked and never synced or restored to another device. Without it the
/// cache can't be read, so a restored backup starts empty instead of
/// exposing the device tokens it holds.
enum Keychain {
    private static let service = "dev.orbit.mobile"
    private static let account = "cache-key"

    /// The key, made on first launch.
    static func cacheKey(makeNew: () -> Data) -> Data {
        if let existing = read() {
            return existing
        }
        let key = makeNew()
        store(key)
        return key
    }

    private static func read() -> Data? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess else { return nil }
        return item as? Data
    }

    private static func store(_ key: Data) {
        let attributes: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecValueData as String: key,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        SecItemDelete(attributes as CFDictionary)
        SecItemAdd(attributes as CFDictionary, nil)
    }
}
