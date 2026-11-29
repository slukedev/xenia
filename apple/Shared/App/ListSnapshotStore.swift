import Foundation
import Synchronization
import XeniaCore

/// The lists as they last looked, kept so the next launch draws them on the first frame as
/// Messages does, instead of a loading shape. They hold what the lists show (names, the last
/// message's preview), so they live in the app's own container, protected like its other files,
/// and go away with the last account.
nonisolated enum ListSnapshotStore {
    static let files = ListSnapshotFiles(folder: URL.applicationSupportDirectory, shareTargets: ShareTargetCache.url)

    /// The saved lists, only for accounts still on this device.
    static func load(accounts: Set<AccountId>) -> ListSnapshot? { files.load(accounts: accounts) }

    static func save(_ snapshot: ListSnapshot) { files.save(snapshot) }

    static func forget(accounts: Set<AccountId>) { files.forget(accounts: accounts) }

    static func remove() { files.remove() }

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

/// The snapshot and the share sheet's targets on disk. Writes happen off the main thread, one at a
/// time, and a write started before the lists were forgotten never lands after.
nonisolated final class ListSnapshotFiles: Sendable {
    /// Version 4: every account's conversations. Earlier versions held one session's and are
    /// removed rather than read.
    private static let name = "List Snapshot v4"
    private static let legacyPrefix = "List Snapshot "

    let folder: URL
    let shareTargets: URL?
    /// Bumped by every forget; a write holds it while it writes and skips once it moved on.
    private let generation = Mutex(0)

    init(folder: URL, shareTargets: URL?) {
        self.folder = folder
        self.shareTargets = shareTargets
    }

    var url: URL { folder.appending(path: Self.name, directoryHint: .notDirectory) }

    func load(accounts: Set<AccountId>) -> ListSnapshot? {
        guard let data = try? Data(contentsOf: url), let snapshot = decodeListSnapshot(bytes: data) else { return nil }
        let kept = snapshot.accounts.filter { accounts.contains($0.account.id) }
        return kept.isEmpty ? nil : ListSnapshot(accounts: kept)
    }

    @discardableResult
    func save(_ snapshot: ListSnapshot) -> Task<Void, Never> {
        let started = generation.withLock { $0 }
        return Task.detached(priority: .utility) { [self] in
            let data = encodeListSnapshot(snapshot: snapshot)
            let targets = ShareTargetCache.make(snapshot)
            generation.withLock { current in
                guard current == started else { return }
                write(data)
                removeLegacy()
                ShareTargetCache.save(targets, to: shareTargets)
            }
        }
    }

    /// Accounts removed from this device leave both files at once; a write already on its way
    /// with them in it is dropped.
    @discardableResult
    func forget(accounts removed: Set<AccountId>) -> Task<Void, Never> {
        generation.withLock { $0 += 1 }
        return Task.detached(priority: .utility) { [self] in
            generation.withLock { _ in
                if let data = try? Data(contentsOf: url), let snapshot = decodeListSnapshot(bytes: data) {
                    let kept = snapshot.accounts.filter { !removed.contains($0.account.id) }
                    if kept.count != snapshot.accounts.count { write(encodeListSnapshot(snapshot: ListSnapshot(accounts: kept))) }
                }
                if let saved = ShareTargetCache.load(from: shareTargets) {
                    let kept = saved.without(accounts: removed)
                    if kept != saved { ShareTargetCache.save(kept, to: shareTargets) }
                }
            }
        }
    }

    /// The last account went: every saved list goes, whatever version, and no write in flight
    /// brings one back.
    func remove() {
        generation.withLock { current in
            current += 1
            ShareTargetCache.remove(at: shareTargets)
            let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
            for file in files where file.lastPathComponent.hasPrefix(Self.legacyPrefix) {
                try? FileManager.default.removeItem(at: file)
            }
        }
    }

    private func write(_ data: Data) {
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        #if os(iOS)
        try? data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        #else
        try? data.write(to: url, options: .atomic)
        #endif
    }

    private func removeLegacy() {
        let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
        for file in files where file.lastPathComponent.hasPrefix(Self.legacyPrefix) && file.lastPathComponent != Self.name {
            try? FileManager.default.removeItem(at: file)
        }
    }
}
