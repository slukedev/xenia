import Foundation
import XeniaCore

/// The lists as they last looked, kept so the next launch draws them on the first frame as
/// Messages does, instead of a loading shape. They hold what the lists show (names, the last
/// message's preview), so they live in the app's own container, protected like its other files,
/// and go away with the last account.
nonisolated enum ListSnapshotStore {
    /// Version 4: every account's conversations. Earlier versions held one session's and are
    /// removed rather than read.
    private static let name = "List Snapshot v4"
    private static let legacyPrefix = "List Snapshot "
    private static var folder: URL { URL.applicationSupportDirectory }
    private static var url: URL { folder.appending(path: name, directoryHint: .notDirectory) }

    /// The saved lists, only for accounts still on this device.
    static func load(accounts: Set<AccountId>) -> ListSnapshot? {
        guard let data = try? Data(contentsOf: url), let snapshot = decodeListSnapshot(bytes: data) else { return nil }
        let kept = snapshot.accounts.filter { accounts.contains($0.account.id) }
        return kept.isEmpty ? nil : ListSnapshot(accounts: kept)
    }

    /// Writes off the main thread.
    static func save(_ snapshot: ListSnapshot) {
        let url = url
        let folder = folder
        Task.detached(priority: .utility) {
            let data = encodeListSnapshot(snapshot: snapshot)
            try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            #if os(iOS)
            try? data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            #else
            try? data.write(to: url, options: .atomic)
            #endif
            removeLegacy()
        }
    }

    /// The last account went: every saved list goes, whatever version.
    static func remove() {
        let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
        for file in files where file.lastPathComponent.hasPrefix(legacyPrefix) {
            try? FileManager.default.removeItem(at: file)
        }
    }

    private static func removeLegacy() {
        let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
        for file in files where file.lastPathComponent.hasPrefix(legacyPrefix) && file.lastPathComponent != name {
            try? FileManager.default.removeItem(at: file)
        }
    }

    /// The snapshot of what the lists hold now, built off the main thread.
    @concurrent
    static func make(
        _ directory: ConversationDirectory, accounts: [AccountInfo], needsVerification: Set<AccountId>
    ) async -> ListSnapshot {
        let byAccount = Dictionary(grouping: directory.ordered, by: \.accountId)
        return ListSnapshot(accounts: accounts.filter(\.isSignedIn).map { account in
            SnapshotAccount(
                account: AccountLabel(
                    id: account.id, network: account.network, title: account.title, color: account.color,
                    symbol: account.symbol, address: account.address
                ),
                avatarUrl: account.avatarUrl,
                conversations: byAccount[account.id] ?? [],
                needsVerification: needsVerification.contains(account.id)
            )
        })
    }
}

/// The lists rebuilt from a snapshot, the way the core orders them, for the first frame only:
/// the live lists replace them within moments.
nonisolated enum SnapshotLists {
    struct Restored: Sendable {
        var together: ConversationList
        var accounts: [AccountId: ConversationList]
        var categories: [String: ConversationList]
    }

    /// The most pins the core shows.
    static let maxPins = 9

    static func restore(_ snapshot: ListSnapshot, categories: [AccountId: String]) -> Restored {
        let all = snapshot.accounts.flatMap(\.conversations)
        var byCategory: [String: [ConversationSummary]] = [:]
        for summary in all {
            if let category = categories[summary.accountId] { byCategory[category, default: []].append(summary) }
        }
        return Restored(
            together: list(all),
            accounts: Dictionary(snapshot.accounts.map { ($0.account.id, list($0.conversations)) }, uniquingKeysWith: { first, _ in first }),
            categories: byCategory.mapValues(list)
        )
    }

    /// Pins in their arranged order (placed ones first, the rest by name), then invitations, then
    /// newest activity first; archived conversations behind the Archived row.
    static func list(_ conversations: [ConversationSummary]) -> ConversationList {
        let live = conversations.filter { !$0.isArchived }
        let archived = conversations.filter(\.isArchived).sorted { $0.timestampMs > $1.timestampMs }
        let pinned = live.filter { $0.isPinned && !$0.isInvite }.sorted { a, b in
            switch (a.pinOrder, b.pinOrder) {
            case let (x?, y?): x < y
            case (.some, nil): true
            case (nil, .some): false
            case (nil, nil): a.name.localizedStandardCompare(b.name) == .orderedAscending
            }
        }
        let pins = Array(pinned.prefix(maxPins))
        let pinRefs = Set(pins.map(\.ref))
        let rows = live.filter { !pinRefs.contains($0.ref) }.sorted { a, b in
            if a.isInvite != b.isInvite { return a.isInvite }
            return a.timestampMs > b.timestampMs
        }
        let unread = live.filter(\.isUnread)
        return ConversationList(
            fingerprint: 1,
            pins: pins,
            rows: rows,
            archived: archived,
            archive: ArchiveSummary(count: UInt32(archived.count), unread: UInt32(archived.filter(\.isUnread).count)),
            showsArchiveRow: !archived.isEmpty,
            unread: UnreadCounts(
                total: UInt32(unread.count),
                chats: UInt32(unread.filter { $0.scope == .chats }.count),
                rooms: UInt32(unread.filter { $0.scope == .rooms }.count)
            )
        )
    }
}

/// How the lists were organized, kept on this device so the first frame has the right layout
/// before the core has read its own settings.
nonisolated struct OrganizeMirror: Codable, Equatable, Sendable {
    var byAccount: Bool
    /// Each account's category.
    var categories: [String: String]

    private static let key = "xenia.organize.mirror"

    static func load(from defaults: UserDefaults = .standard) -> OrganizeMirror? {
        guard let data = defaults.data(forKey: key) else { return nil }
        return try? JSONDecoder().decode(OrganizeMirror.self, from: data)
    }

    func save(to defaults: UserDefaults = .standard) {
        guard let data = try? JSONEncoder().encode(self) else { return }
        defaults.set(data, forKey: Self.key)
    }

    static func remove(from defaults: UserDefaults = .standard) {
        defaults.removeObject(forKey: key)
    }
}
