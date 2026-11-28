import Foundation
import Security

// MARK: - Settings

/// A key-value store in iCloud. `NSUbiquitousKeyValueStore` in the app; an in-memory one in tests.
protocol CloudKeyValueStore: AnyObject {
    func object(forKey key: String) -> Any?
    func set(_ value: Any?, forKey key: String)
    @discardableResult func synchronize() -> Bool
    /// Every key the store holds.
    var keys: [String] { get }
}

extension NSUbiquitousKeyValueStore: CloudKeyValueStore {
    var keys: [String] { Array(dictionaryRepresentation.keys) }
}

/// Keeps Settings the same on every device signed in to the same iCloud account: a change here
/// goes up at once, a change from another device comes down and applies. Nothing secret goes
/// through it, only the switches in Settings.
@Observable
final class CloudPreferences {
    @ObservationIgnored private let preferences: Preferences
    @ObservationIgnored private let store: CloudKeyValueStore
    @ObservationIgnored private var observer: NSObjectProtocol?

    /// When a change last came from another device, for Settings' status line.
    private(set) var lastRemoteChange: Date?

    init(preferences: Preferences, store: CloudKeyValueStore) {
        self.preferences = preferences
        self.store = store
    }

    /// The iCloud store, or nil when this build can't use iCloud (a Mac debug build has no
    /// iCloud entitlement, and asking for the store without one crashes).
    static var systemStore: CloudKeyValueStore? {
        guard FileManager.default.ubiquityIdentityToken != nil else { return nil }
        #if os(macOS) && DEBUG
        return nil
        #else
        return NSUbiquitousKeyValueStore.default
        #endif
    }

    /// Takes what iCloud has (another device's choices win over this device's defaults), then
    /// follows changes both ways.
    func start(center: NotificationCenter = .default) {
        store.synchronize()
        pull(keys: Preferences.syncedKeys)
        preferences.onSave = { [weak self] key, value in
            self?.store.set(value, forKey: Self.cloudKey(key))
        }
        observer = center.addObserver(
            forName: NSUbiquitousKeyValueStore.didChangeExternallyNotification, object: nil, queue: .main
        ) { [weak self] note in
            let changed = note.userInfo?[NSUbiquitousKeyValueStoreChangedKeysKey] as? [String]
            MainActor.assumeIsolated {
                guard let self else { return }
                let keys = changed.map { $0.compactMap(Self.preferenceKey) } ?? Preferences.syncedKeys
                self.pull(keys: keys)
                self.lastRemoteChange = .now
            }
        }
    }

    func stop(center: NotificationCenter = .default) {
        if let observer { center.removeObserver(observer) }
        observer = nil
        preferences.onSave = nil
    }

    /// Applies iCloud's values for `keys`; keys iCloud hasn't seen go up from this device.
    func pull(keys: [String]) {
        for key in keys {
            if let value = store.object(forKey: Self.cloudKey(key)) as? Bool {
                preferences.apply(remote: value, forKey: key)
            } else if let local = preferences.value(forKey: key) {
                store.set(local, forKey: Self.cloudKey(key))
            }
        }
    }

    static func cloudKey(_ key: String) -> String { "pref.\(key)" }

    static func preferenceKey(_ cloudKey: String) -> String? {
        guard cloudKey.hasPrefix("pref.") else { return nil }
        let key = String(cloudKey.dropFirst("pref.".count))
        return Preferences.syncedKeys.contains(key) ? key : nil
    }
}

// MARK: - Accounts

/// A Matrix account kept in iCloud Keychain so Xenia signs in by itself on your other Apple
/// devices: the server, the Matrix ID, the password and, once there is one, the recovery key.
///
/// iCloud Keychain is end-to-end encrypted: Apple can't read it. Each device still signs in as its
/// own session with its own encryption keys (sharing one session between devices would break
/// Matrix's encryption), and the recovery key lets it read older messages and trust itself.
nonisolated struct CloudAccount: Codable, Equatable, Sendable {
    var homeserver: String
    var userID: String
    var password: String
    var recoveryKey: String?
}

/// Reads and writes the `CloudAccount`s, one Keychain item each. The first account keeps the
/// item it had before Xenia had several, so devices on older versions still sign in with it.
/// Every call is safe without iCloud: it just finds nothing.
nonisolated struct CloudAccountStore {
    private let service = "dev.xenia.account"
    /// The item of the account from before there were several.
    static let firstSlot = "matrix"

    static func slot(for userID: String) -> String { "matrix:" + userID }

    private func query(slot: String?) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrSynchronizable as String: kCFBooleanTrue as Any,
        ]
        if let slot { query[kSecAttrAccount as String] = slot }
        if let group = AppGroup.sharedKeychainGroup {
            query[kSecAttrAccessGroup as String] = group
        }
        #if os(macOS)
        query[kSecUseDataProtectionKeychain as String] = true
        #endif
        return query
    }

    /// Every account kept, the first one first.
    func loadAll() -> [CloudAccount] {
        var query = query(slot: nil)
        query[kSecReturnAttributes as String] = true
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitAll
        var result: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let items = result as? [[String: Any]] else { return [] }
        let decoded: [(slot: String, account: CloudAccount)] = items.compactMap { item in
            guard let data = item[kSecValueData as String] as? Data,
                  let account = try? JSONDecoder().decode(CloudAccount.self, from: data) else { return nil }
            return (item[kSecAttrAccount as String] as? String ?? "", account)
        }
        let first = decoded.filter { $0.slot == Self.firstSlot }.map(\.account)
        var seen = Set(first.map(\.userID))
        let rest = decoded.filter { $0.slot != Self.firstSlot }.map(\.account).filter { seen.insert($0.userID).inserted }
        return first + rest
    }

    func load(userID: String) -> CloudAccount? {
        loadAll().first { $0.userID == userID }
    }

    /// The item an account lives in: the first slot when it's that account's or still free.
    private func slot(for userID: String) -> String {
        let first = load(slot: Self.firstSlot)
        if first == nil || first?.userID == userID { return Self.firstSlot }
        return Self.slot(for: userID)
    }

    private func load(slot: String) -> CloudAccount? {
        var query = query(slot: slot)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess, let data = result as? Data else { return nil }
        return try? JSONDecoder().decode(CloudAccount.self, from: data)
    }

    @discardableResult
    func save(_ value: CloudAccount) -> Bool {
        guard let data = try? JSONEncoder().encode(value) else { return false }
        let query = query(slot: slot(for: value.userID))
        // Synced items can't be "this device only"; after first unlock is the strictest that syncs.
        let attributes: [String: Any] = [
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
            kSecAttrLabel as String: "Xenia (\(value.userID))",
        ]
        let status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            return SecItemAdd(query.merging(attributes) { $1 } as CFDictionary, nil) == errSecSuccess
        }
        return status == errSecSuccess
    }

    /// Updates a saved account in place (a new recovery key, a new password).
    func update(userID: String, _ change: (inout CloudAccount) -> Void) {
        guard var current = load(userID: userID) else { return }
        change(&current)
        save(current)
    }

    func delete(userID: String) {
        SecItemDelete(query(slot: slot(for: userID)) as CFDictionary)
    }

    func deleteAll() {
        SecItemDelete(query(slot: nil) as CFDictionary)
    }
}
