import Foundation
import LiteBridgeCore
import Security

/// Everything needed to reach this device's hub. Written once at enrollment, as one Keychain item.
struct HubLink: Codable, Equatable {
    let address: HubAddress
    let fingerprint: String
    let deviceID: String
    let token: String
}

/// What the user can switch off in settings. Each switch covers both directions.
struct Features: Codable, Equatable {
    var text = true
    var files = true
    var otp = true
    var notifications = true
}

@MainActor
enum Settings {
    /// Follows the bundle id, so a dev build (com.litebridge.mac.dev) never reads or overwrites the real app's link.
    private static let keychainService = Bundle.main.bundleIdentifier ?? "com.litebridge.mac"
    private static let linkAccount = "hub-link"
    private static let featuresKey = "features"
    /// v0.1 kept the address here; it still fills in the enrollment form.
    private static let addressKey = "hubAddress"

    static var link: HubLink? {
        keychainData(linkAccount).flatMap { try? JSONDecoder().decode(HubLink.self, from: $0) }
    }

    static func saveLink(_ link: HubLink?) throws {
        let query = baseQuery(linkAccount) as CFDictionary
        var status: OSStatus
        if let link {
            let data = try JSONEncoder().encode(link)
            // Preserve the old token and its access controls if the update is denied.
            status = SecItemUpdate(query, [kSecValueData as String: data] as CFDictionary)
            if status == errSecItemNotFound {
                var attributes = baseQuery(linkAccount)
                attributes[kSecValueData as String] = data
                attributes[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
                status = SecItemAdd(attributes as CFDictionary, nil)
            }
        } else {
            status = SecItemDelete(query)
            if status == errSecItemNotFound { status = errSecSuccess }
        }
        guard status == errSecSuccess else {
            throw NSError(domain: NSOSStatusErrorDomain, code: Int(status),
                          userInfo: [NSLocalizedDescriptionKey: "Could not update the LiteBridge Keychain entry. Check Keychain access."])
        }
        if let link { UserDefaults.standard.set(link.address.display, forKey: addressKey) }
    }

    static var lastAddress: String? { UserDefaults.standard.string(forKey: addressKey) }

    /// The Mac key that switches the phone keyboard between Korean and English while controlling it.
    static var languageKey: UInt16 {
        get { (UserDefaults.standard.object(forKey: "languageKey") as? Int).map { UInt16(clamping: $0) } ?? KeyMap.capsLock }
        set { UserDefaults.standard.set(Int(newValue), forKey: "languageKey") }
    }

    static var toggleShortcut: Shortcut {
        get { UserDefaults.standard.data(forKey: "toggleShortcut").flatMap { try? JSONDecoder().decode(Shortcut.self, from: $0) } ?? .standard }
        set { UserDefaults.standard.set(try? JSONEncoder().encode(newValue), forKey: "toggleShortcut") }
    }

    /// Shortcuts for phone actions while controlling. A missing action is one the user left unbound.
    static var phoneShortcuts: [PhoneAction: Shortcut] {
        get { UserDefaults.standard.data(forKey: "phoneShortcuts").flatMap { try? JSONDecoder().decode([PhoneAction: Shortcut].self, from: $0) } ?? PhoneAction.defaults }
        set { UserDefaults.standard.set(try? JSONEncoder().encode(newValue), forKey: "phoneShortcuts") }
    }

    /// The device id of the phone the user chose to control; nil picks the first phone online.
    static var controlTargetID: String? {
        get { UserDefaults.standard.string(forKey: "controlTarget") }
        set { UserDefaults.standard.set(newValue, forKey: "controlTarget") }
    }

    static var features: Features {
        get { UserDefaults.standard.data(forKey: featuresKey).flatMap { try? JSONDecoder().decode(Features.self, from: $0) } ?? Features() }
        set { UserDefaults.standard.set(try? JSONEncoder().encode(newValue), forKey: featuresKey) }
    }

    private static func keychainData(_ account: String) -> Data? {
        var query = baseQuery(account)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess else { return nil }
        return item as? Data
    }

    private static func baseQuery(_ account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account,
        ]
    }
}
