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
        pull(keys: Self.allKeys)
        preferences.onSave = { [weak self] key, value in
            self?.store.set(value, forKey: Self.cloudKey(key))
        }
        preferences.onSaveNumber = { [weak self] key, value in
            self?.store.set(value, forKey: Self.cloudKey(key))
        }
        observer = center.addObserver(
            forName: NSUbiquitousKeyValueStore.didChangeExternallyNotification, object: nil, queue: .main
        ) { [weak self] note in
            let changed = note.userInfo?[NSUbiquitousKeyValueStoreChangedKeysKey] as? [String]
            MainActor.assumeIsolated {
                guard let self else { return }
                let keys = changed.map { $0.compactMap(Self.preferenceKey) } ?? Self.allKeys
                self.pull(keys: keys)
                self.lastRemoteChange = .now
            }
        }
    }

    func stop(center: NotificationCenter = .default) {
        if let observer { center.removeObserver(observer) }
        observer = nil
        preferences.onSave = nil
        preferences.onSaveNumber = nil
    }

    /// Applies iCloud's values for `keys`; keys iCloud hasn't seen go up from this device.
    func pull(keys: [String]) {
        for key in keys {
            if Preferences.syncedNumberKeys.contains(key) {
                if let value = store.object(forKey: Self.cloudKey(key)) as? Int {
                    preferences.apply(remote: value, forKey: key)
                } else if let local = preferences.number(forKey: key) {
                    store.set(local, forKey: Self.cloudKey(key))
                }
            } else if let value = store.object(forKey: Self.cloudKey(key)) as? Bool {
                preferences.apply(remote: value, forKey: key)
            } else if let local = preferences.value(forKey: key) {
                store.set(local, forKey: Self.cloudKey(key))
            }
        }
    }

    static let allKeys = Preferences.syncedKeys + Preferences.syncedNumberKeys

    static func cloudKey(_ key: String) -> String { "pref.\(key)" }

    static func preferenceKey(_ cloudKey: String) -> String? {
        guard cloudKey.hasPrefix("pref.") else { return nil }
        let key = String(cloudKey.dropFirst("pref.".count))
        return allKeys.contains(key) ? key : nil
    }
}

// MARK: - Accounts

nonisolated enum CloudNetwork: String, Codable, Sendable {
    case matrix, xmpp
}

/// An account kept in iCloud Keychain so Xenia signs in by itself on your other Apple devices:
/// for Matrix the server, the Matrix ID, the password and, once there is one, the recovery key;
/// for XMPP the address and the password.
///
/// iCloud Keychain is end-to-end encrypted: Apple can't read it. Each device still signs in as its
/// own session (a Matrix session, an XMPP resource) with its own encryption keys: sharing them
/// between devices would break Matrix's and OMEMO's encryption. The recovery key lets a Matrix
/// session read older messages and trust itself.
nonisolated struct CloudAccount: Codable, Equatable, Sendable {
    var network: CloudNetwork = .matrix
    /// Matrix only; empty for XMPP, whose server comes from the address.
    var homeserver: String
    /// The Matrix ID, or the XMPP address.
    var userID: String
    var password: String
    var recoveryKey: String?
}

extension CloudAccount {
    /// Items saved before XMPP had any are Matrix's.
    nonisolated init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        network = try container.decodeIfPresent(CloudNetwork.self, forKey: .network) ?? .matrix
        homeserver = try container.decode(String.self, forKey: .homeserver)
        userID = try container.decode(String.self, forKey: .userID)
        password = try container.decode(String.self, forKey: .password)
        recoveryKey = try container.decodeIfPresent(String.self, forKey: .recoveryKey)
    }
}

/// Where the accounts' items live, by slot: iCloud Keychain in the app, memory in tests.
nonisolated protocol CloudAccountItems: Sendable {
    func all() -> [(slot: String, data: Data)]
    func data(slot: String) -> Data?
    func write(_ data: Data, slot: String, label: String) -> Bool
    func remove(slot: String)
    func removeAll()
}

/// Reads and writes the `CloudAccount`s, one Keychain item each. The first account keeps the
/// item it had before Xenia had several, so devices on older versions still sign in with it.
/// Every call is safe without iCloud: it just finds nothing.
nonisolated struct CloudAccountStore: Sendable {
    /// The item of the account from before there were several.
    static let firstSlot = "matrix"

    static func slot(for userID: String) -> String { "matrix:" + userID }

    private let items: any CloudAccountItems
    /// Where older versions kept the items: the group every extension can read. They move out
    /// of it, since only the app needs a password or a recovery key.
    private let legacy: (any CloudAccountItems)?
    /// The first account's own item, for Matrix only: XMPP accounts came after there were several.
    private let sharedFirstSlot: String?
    private let prefix: String

    init(items: any CloudAccountItems, legacy: (any CloudAccountItems)? = nil, network: CloudNetwork = .matrix) {
        self.items = items
        self.legacy = legacy
        sharedFirstSlot = network == .matrix ? Self.firstSlot : nil
        prefix = network.rawValue + ":"
    }

    /// The XMPP accounts' items: their own service, so older versions, which know only Matrix,
    /// never try to sign in to one.
    static func xmpp() -> CloudAccountStore {
        let group = AppGroup.accountsKeychainGroup ?? AppGroup.sharedKeychainGroup
        return CloudAccountStore(items: KeychainAccountItems(group: group, service: KeychainAccountItems.xmppService), network: .xmpp)
    }

    /// The app's own iCloud Keychain items, in the group only the app has.
    init() {
        if let group = AppGroup.accountsKeychainGroup {
            self.init(items: KeychainAccountItems(group: group), legacy: KeychainAccountItems(group: AppGroup.sharedKeychainGroup))
        } else {
            self.init(items: KeychainAccountItems(group: AppGroup.sharedKeychainGroup))
        }
    }

    /// Moves what older versions saved into the app's own group. An item leaves the old group
    /// only once the new one holds the same data: one there that differs was written since by an
    /// older version (a new password, a new recovery key), so it wins.
    func migrate() {
        guard let legacy else { return }
        for item in legacy.all() {
            let label = Self.decode(item.data).map { Self.label($0) } ?? "Xenia"
            if items.data(slot: item.slot) == item.data || items.write(item.data, slot: item.slot, label: label) {
                legacy.remove(slot: item.slot)
            }
        }
    }

    /// Every account kept, the first one first.
    func loadAll() -> [CloudAccount] {
        migrate()
        let decoded = saved()
        let first = decoded.filter { $0.slot == sharedFirstSlot }.map(\.account)
        var seen = Set(first.map(\.userID))
        let rest = decoded.filter { $0.slot != sharedFirstSlot }.map(\.account).filter { seen.insert($0.userID).inserted }
        return first + rest
    }

    func load(userID: String) -> CloudAccount? {
        loadAll().first { $0.userID == userID }
    }

    /// The app's items, and any the old group still holds because the move didn't take (a
    /// build signed without the app's group).
    private func saved() -> [(slot: String, account: CloudAccount)] {
        let current = items.all()
        let slots = Set(current.map(\.slot))
        let left = legacy?.all().filter { !slots.contains($0.slot) } ?? []
        return (current + left).compactMap { item in Self.decode(item.data).map { (item.slot, $0) } }
    }

    /// The item an account lives in: the one already holding it (its own before the first),
    /// else the first while that's free, else its own.
    private func slot(for userID: String) -> String {
        let saved = saved()
        let own = prefix + userID
        guard let sharedFirstSlot else { return own }
        if saved.contains(where: { $0.slot == own && $0.account.userID == userID }) { return own }
        guard let first = saved.first(where: { $0.slot == sharedFirstSlot }) else { return sharedFirstSlot }
        return first.account.userID == userID ? sharedFirstSlot : own
    }

    @discardableResult
    func save(_ value: CloudAccount) -> Bool {
        migrate()
        guard let data = try? JSONEncoder().encode(value) else { return false }
        let slot = slot(for: value.userID)
        if items.write(data, slot: slot, label: Self.label(value)) { return true }
        return legacy?.write(data, slot: slot, label: Self.label(value)) ?? false
    }

    /// Updates a saved account in place (a new recovery key, a new password).
    func update(userID: String, _ change: (inout CloudAccount) -> Void) {
        guard var current = load(userID: userID) else { return }
        change(&current)
        save(current)
    }

    /// Every item holding the account goes, wherever it was saved.
    func delete(userID: String) {
        migrate()
        var slots: Set = [prefix + userID]
        for item in saved() where item.account.userID == userID { slots.insert(item.slot) }
        for slot in slots {
            items.remove(slot: slot)
            legacy?.remove(slot: slot)
        }
    }

    func deleteAll() {
        items.removeAll()
        legacy?.removeAll()
    }

    private static func decode(_ data: Data) -> CloudAccount? {
        try? JSONDecoder().decode(CloudAccount.self, from: data)
    }

    private static func label(_ account: CloudAccount) -> String { "Xenia (\(account.userID))" }
}

/// The accounts' items in iCloud Keychain, in one access group.
nonisolated struct KeychainAccountItems: CloudAccountItems {
    static let matrixService = "dev.xenia.account"
    static let xmppService = "dev.xenia.account.xmpp"
    let group: String?
    let service: String

    init(group: String?, service: String = Self.matrixService) {
        self.group = group
        self.service = service
    }

    private func query(slot: String?) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrSynchronizable as String: kCFBooleanTrue as Any,
        ]
        if let slot { query[kSecAttrAccount as String] = slot }
        if let group { query[kSecAttrAccessGroup as String] = group }
        #if os(macOS)
        query[kSecUseDataProtectionKeychain as String] = true
        #endif
        return query
    }

    func all() -> [(slot: String, data: Data)] {
        var query = query(slot: nil)
        query[kSecReturnAttributes as String] = true
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitAll
        var result: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let found = result as? [[String: Any]] else { return [] }
        return found.compactMap { item in
            guard let data = item[kSecValueData as String] as? Data else { return nil }
            return (item[kSecAttrAccount as String] as? String ?? "", data)
        }
    }

    func data(slot: String) -> Data? {
        var query = query(slot: slot)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess else { return nil }
        return result as? Data
    }

    func write(_ data: Data, slot: String, label: String) -> Bool {
        let query = query(slot: slot)
        // Synced items can't be "this device only"; after first unlock is the strictest that syncs.
        let attributes: [String: Any] = [
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
            kSecAttrLabel as String: label,
        ]
        let status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            return SecItemAdd(query.merging(attributes) { $1 } as CFDictionary, nil) == errSecSuccess
        }
        return status == errSecSuccess
    }

    func remove(slot: String) {
        SecItemDelete(query(slot: slot) as CFDictionary)
    }

    func removeAll() {
        SecItemDelete(query(slot: nil) as CFDictionary)
    }
}
