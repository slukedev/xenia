import Foundation
import XeniaCore

extension ConversationRef {
    /// One string for places that keep a conversation as text: scene storage, Handoff, Spotlight,
    /// notifications and Siri. Account IDs are UUIDs, so the first "|" always ends one.
    nonisolated var key: String { accountId + "|" + id }

    nonisolated init?(key: String) {
        guard let bar = key.firstIndex(of: "|") else { return nil }
        let account = String(key[..<bar])
        let id = String(key[key.index(after: bar)...])
        guard !account.isEmpty, !id.isEmpty else { return nil }
        self.init(accountId: account, id: id)
    }
}

/// The app's badge with several accounts: each account's count is kept apart, here or by the
/// notification extension from a push, and the badge is their sum. One account's server sets
/// the badge itself while it's the only account.
nonisolated struct BadgeLedger: Equatable, Sendable {
    private(set) var counts: [String: Int]

    init(counts: [String: Int] = [:]) {
        self.counts = counts.filter { $0.value > 0 }
    }

    var total: Int { counts.values.reduce(0, +) }

    mutating func set(_ count: Int, for account: String) {
        counts[account] = count > 0 ? count : nil
    }

    /// Accounts that aren't on this device any more stop counting.
    mutating func keep(only accounts: Set<String>) {
        counts = counts.filter { accounts.contains($0.key) }
    }

    private static let key = "xenia.badge.v1"

    /// Shared between the app and the notification extension.
    static func load(from defaults: UserDefaults) -> BadgeLedger {
        let stored = defaults.dictionary(forKey: key) as? [String: Int] ?? [:]
        return BadgeLedger(counts: stored)
    }

    func save(to defaults: UserDefaults) {
        defaults.set(counts, forKey: Self.key)
    }
}
