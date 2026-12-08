import Foundation

/// A choice and when it was made, so the newest choice wins on every device.
nonisolated struct Stamped<Value: Codable & Equatable & Sendable>: Codable, Equatable, Sendable {
    var value: Value
    var at: Date

    /// The newer of the two; on a tie, the same one on every device.
    func merged(with other: Stamped) -> Stamped {
        if other.at != at { return other.at > at ? other : self }
        return Self.tieOrder(other.value) > Self.tieOrder(value) ? other : self
    }

    private static func tieOrder(_ value: Value) -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        return (try? encoder.encode([value])).map { String(decoding: $0, as: UTF8.self) } ?? ""
    }
}

nonisolated func newer<Value>(_ a: Stamped<Value>?, _ b: Stamped<Value>?) -> Stamped<Value>? {
    guard let a else { return b }
    guard let b else { return a }
    return a.merged(with: b)
}

/// Which accounts you have and how they're organized, the same on every device: each account's
/// name, color and symbol, its category, their order, the categories, and Together or By Account.
///
/// Nothing secret: passwords stay in iCloud Keychain. Every field merges on its own, newest
/// choice first, and a removed account or category leaves a tombstone so it stays removed.
nonisolated struct CloudLayout: Codable, Equatable, Sendable {
    static let currentVersion = 1
    /// What this device's own choices are stamped with before it ever synced: any real choice
    /// made on a device that did sync wins over them.
    static let seedDate = Date(timeIntervalSince1970: 1)
    /// Tombstones this old are gone: every device has long heard of them.
    static let tombstoneLifetime: TimeInterval = 180 * 24 * 3600

    enum Mode: String, Codable, Sendable { case together, byAccount }

    struct Account: Codable, Equatable, Sendable {
        var added: Date
        var removed: Date?
        var name: Stamped<String>?
        var color: Stamped<UInt32>?
        var symbol: Stamped<String>?
        var category: Stamped<String?>?

        var isLive: Bool { removed.map { $0 < added } ?? true }

        func merged(with other: Account) -> Account {
            Account(
                added: max(added, other.added),
                removed: [removed, other.removed].compactMap(\.self).max(),
                name: newer(name, other.name),
                color: newer(color, other.color),
                symbol: newer(symbol, other.symbol),
                category: newer(category, other.category)
            )
        }
    }

    struct Category: Codable, Equatable, Sendable {
        var added: Date
        var removed: Date?
        var name: Stamped<String>
        var color: Stamped<UInt32>
        var symbol: Stamped<String>

        var isLive: Bool { removed.map { $0 < added } ?? true }

        func merged(with other: Category) -> Category {
            Category(
                added: max(added, other.added),
                removed: [removed, other.removed].compactMap(\.self).max(),
                name: name.merged(with: other.name),
                color: color.merged(with: other.color),
                symbol: symbol.merged(with: other.symbol)
            )
        }
    }

    var version = Self.currentVersion
    /// By `key(network:address:)`.
    var accounts: [String: Account] = [:]
    /// By the category's ID, which the core made on the device that added it.
    var categories: [String: Category] = [:]
    var accountOrder: Stamped<[String]>?
    var categoryOrder: Stamped<[String]>?
    var mode: Stamped<Mode>?

    /// An account the same on every device: its network and its address.
    static func key(network: String, address: String) -> String { "\(network):\(address)" }

    // MARK: Reading

    /// The accounts still here, in order: as last arranged, then the rest as they were added.
    var liveAccounts: [String] {
        let live = accounts.filter { $0.value.isLive }
        return Self.ordered(Array(live.keys), by: accountOrder?.value) { live[$0]?.added ?? .distantPast }
    }

    var liveCategories: [(id: String, category: Category)] {
        let live = categories.filter { $0.value.isLive }
        return Self.ordered(Array(live.keys), by: categoryOrder?.value) { live[$0]?.added ?? .distantPast }
            .compactMap { id in live[id].map { (id, $0) } }
    }

    /// Removed on some device, and not added again since.
    func isRemoved(_ key: String) -> Bool {
        accounts[key].map { !$0.isLive } ?? false
    }

    /// The account's category, if that category is still here.
    func category(of key: String) -> String?? {
        guard let chosen = accounts[key]?.category else { return nil }
        guard let id = chosen.value else { return .some(nil) }
        return categories[id]?.isLive == true ? .some(id) : .some(nil)
    }

    private static func ordered(_ keys: [String], by order: [String]?, added: (String) -> Date) -> [String] {
        let rank = Dictionary((order ?? []).enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        return keys.sorted { a, b in
            switch (rank[a], rank[b]) {
            case let (x?, y?): x < y
            case (_?, nil): true
            case (nil, _?): false
            case (nil, nil): (added(a), a) < (added(b), b)
            }
        }
    }

    // MARK: Changing

    /// An account signed in here by hand: it's here again even if it was removed before.
    mutating func addAccount(_ key: String, at date: Date) {
        if var existing = accounts[key] {
            guard !existing.isLive else { return }
            existing.added = date
            accounts[key] = existing
        } else {
            accounts[key] = Account(added: date)
        }
    }

    mutating func removeAccount(_ key: String, at date: Date) {
        var entry = accounts[key] ?? Account(added: .distantPast)
        entry.removed = date
        accounts[key] = entry
    }

    mutating func setLook(_ key: String, name: String, color: UInt32, symbol: String, at date: Date) {
        guard var entry = accounts[key] else { return }
        entry.name = Stamped(value: name, at: date)
        entry.color = Stamped(value: color, at: date)
        entry.symbol = Stamped(value: symbol, at: date)
        accounts[key] = entry
    }

    mutating func setCategory(_ id: String?, of key: String, at date: Date) {
        accounts[key]?.category = Stamped(value: id, at: date)
    }

    mutating func setAccountOrder(_ keys: [String], at date: Date) {
        accountOrder = Stamped(value: keys, at: date)
    }

    mutating func setCategory(id: String, name: String, color: UInt32, symbol: String, at date: Date) {
        if var existing = categories[id] {
            existing.name = Stamped(value: name, at: date)
            existing.color = Stamped(value: color, at: date)
            existing.symbol = Stamped(value: symbol, at: date)
            if !existing.isLive { existing.added = date }
            categories[id] = existing
        } else {
            categories[id] = Category(
                added: date, name: Stamped(value: name, at: date), color: Stamped(value: color, at: date),
                symbol: Stamped(value: symbol, at: date)
            )
        }
    }

    mutating func removeCategory(_ id: String, at date: Date) {
        categories[id]?.removed = date
    }

    mutating func setCategoryOrder(_ ids: [String], at date: Date) {
        categoryOrder = Stamped(value: ids, at: date)
    }

    mutating func setMode(_ mode: Mode, at date: Date) {
        self.mode = Stamped(value: mode, at: date)
    }

    // MARK: Merging

    /// Both devices' choices, field by field: the same result whichever device merges.
    func merged(with other: CloudLayout) -> CloudLayout {
        var out = CloudLayout()
        out.version = max(version, other.version)
        out.accounts = accounts.merging(other.accounts) { $0.merged(with: $1) }
        out.categories = categories.merging(other.categories) { $0.merged(with: $1) }
        out.accountOrder = newer(accountOrder, other.accountOrder)
        out.categoryOrder = newer(categoryOrder, other.categoryOrder)
        out.mode = newer(mode, other.mode)
        return out
    }

    /// Without tombstones every device has had time to hear of.
    func pruned(now: Date) -> CloudLayout {
        var out = self
        func isOld(_ removed: Date?, _ live: Bool) -> Bool {
            guard !live, let removed else { return false }
            return now.timeIntervalSince(removed) > Self.tombstoneLifetime
        }
        out.accounts = accounts.filter { !isOld($0.value.removed, $0.value.isLive) }
        out.categories = categories.filter { !isOld($0.value.removed, $0.value.isLive) }
        return out
    }

    // MARK: Format

    func encoded() -> Data? {
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .millisecondsSince1970
        encoder.outputFormatting = .sortedKeys
        return try? encoder.encode(self)
    }

    static func decode(_ data: Data) -> CloudLayout? {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .millisecondsSince1970
        return try? decoder.decode(CloudLayout.self, from: data)
    }
}

/// Keeps the `CloudLayout` in iCloud's key-value store: one versioned blob, merged with what
/// comes down and written back when this device adds something.
@MainActor
final class CloudLayoutSync {
    nonisolated static let key = "layout.v1"

    private let store: CloudKeyValueStore
    private let now: () -> Date
    private var observer: NSObjectProtocol?
    private(set) var layout = CloudLayout()
    private(set) var isRunning = false
    /// Written by a newer Xenia that may know fields this one doesn't: read it, never write it.
    private var isReadOnly = false
    /// Another device changed the layout.
    var onChange: (() -> Void)?

    init(store: CloudKeyValueStore, now: @escaping () -> Date = { .now }) {
        self.store = store
        self.now = now
    }

    func start(center: NotificationCenter = .default) {
        guard !isRunning else { return }
        isRunning = true
        observer = center.addObserver(
            forName: NSUbiquitousKeyValueStore.didChangeExternallyNotification, object: nil, queue: .main
        ) { [weak self] note in
            let changed = note.userInfo?[NSUbiquitousKeyValueStoreChangedKeysKey] as? [String]
            let reason = note.userInfo?[NSUbiquitousKeyValueStoreChangeReasonKey] as? Int
            MainActor.assumeIsolated {
                guard let self, changed?.contains(Self.key) ?? true else { return }
                self.receive(accountChanged: reason == NSUbiquitousKeyValueStoreAccountChange)
            }
        }
        store.synchronize()
        receive(accountChanged: false, notifies: false)
    }

    func stop(center: NotificationCenter = .default) {
        if let observer { center.removeObserver(observer) }
        observer = nil
        isRunning = false
    }

    /// A change made on this device: it goes up at once.
    func change(_ edit: (inout CloudLayout, Date) -> Void) {
        guard isRunning else { return }
        let before = layout
        edit(&layout, now())
        if layout != before { write() }
    }

    private func receive(accountChanged: Bool, notifies: Bool = true) {
        let remote = read() ?? CloudLayout()
        // Another iCloud account: its layout, not a mix of two people's.
        let merged = (accountChanged ? remote : layout.merged(with: remote)).pruned(now: now())
        let changed = merged != layout
        layout = merged
        if layout != remote { write() }
        if changed, notifies { onChange?() }
    }

    private func read() -> CloudLayout? {
        guard let data = store.object(forKey: Self.key) as? Data else { return nil }
        struct Header: Decodable { var version: Int }
        let version = (try? JSONDecoder().decode(Header.self, from: data))?.version ?? CloudLayout.currentVersion
        isReadOnly = version > CloudLayout.currentVersion
        return CloudLayout.decode(data)
    }

    private func write() {
        guard !isReadOnly, let data = layout.encoded() else { return }
        store.set(data, forKey: Self.key)
    }
}
