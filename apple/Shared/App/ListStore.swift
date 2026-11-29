import Foundation
import Observation
import XeniaCore

/// Which of the core's lists a screen shows.
enum ListSource: Hashable {
    /// Every account together.
    case together
    /// One category's accounts together.
    case category(String)
    /// One account.
    case account(AccountId)

    var accountID: AccountId? {
        if case .account(let id) = self { id } else { nil }
    }

    /// For scene storage.
    var key: String {
        switch self {
        case .together: "together"
        case .category(let id): "category:" + id
        case .account(let id): "account:" + id
        }
    }

    init?(key: String) {
        if key == "together" {
            self = .together
        } else if key.hasPrefix("category:") {
            self = .category(String(key.dropFirst("category:".count)))
        } else if key.hasPrefix("account:") {
            self = .account(String(key.dropFirst("account:".count)))
        } else {
            return nil
        }
    }
}

/// One list, observed on its own: a message in another account's list doesn't draw this one.
@Observable
final class ListBox {
    private(set) var list: ConversationList
    /// Its first full list has arrived: an empty list now really means no conversations.
    private(set) var isLoaded: Bool

    init(list: ConversationList = .empty, isLoaded: Bool = false) {
        self.list = list
        self.isLoaded = isLoaded
    }

    /// Assigns only what changed, so an unchanged list draws nothing.
    func assign(_ list: ConversationList, isLoaded: Bool) {
        if self.list.fingerprint != list.fingerprint { self.list = list }
        if self.isLoaded != isLoaded { self.isLoaded = isLoaded }
    }
}

/// One conversation's summary, observed on its own.
@Observable
final class ConversationBox {
    var summary: ConversationSummary?

    init(summary: ConversationSummary?) {
        self.summary = summary
    }
}

extension ConversationList {
    nonisolated static let empty = ConversationList(
        fingerprint: 0, pins: [], rows: [], archived: [], archive: ArchiveSummary(count: 0, unread: 0),
        showsArchiveRow: false, unread: UnreadCounts(total: 0, chats: 0, rooms: 0)
    )

    /// Pins, then rows, as drawn top to bottom.
    nonisolated var shown: [ConversationSummary] { pins + rows }

    nonisolated var isEmpty: Bool { pins.isEmpty && rows.isEmpty }
}

extension ListQuery {
    nonisolated static let plain = ListQuery(filter: .all, kind: nil, text: "")

    /// No filter and no text: the lists hold every conversation, with pins and the Archived row.
    nonisolated var isPlain: Bool { filter == .all && kind == nil && text.trimmingCharacters(in: .whitespaces).isEmpty }
}

/// The core's list changes turned back into whole lists: each summary is kept once, and a list
/// whose fingerprint didn't change is the one from before.
nonisolated struct ListMirror: Sendable {
    private var summaries: [UInt32: ConversationSummary] = [:]
    private var last: ListState?

    init() {}

    mutating func apply(_ change: ListChange) -> ListState {
        for slot in change.removed { summaries[slot] = nil }
        for item in change.summaries { summaries[item.slot] = item.summary }
        let accounts = Dictionary((last?.accounts ?? []).map { ($0.accountId, $0.list) }, uniquingKeysWith: { first, _ in first })
        let categories = Dictionary((last?.categories ?? []).map { ($0.categoryId, $0.list) }, uniquingKeysWith: { first, _ in first })
        let state = ListState(
            revision: change.revision,
            isLoaded: change.isLoaded,
            query: change.query,
            together: list(change.together, before: last?.together),
            accounts: change.accounts.map {
                AccountList(accountId: $0.accountId, isLoaded: $0.isLoaded, list: list($0.list, before: accounts[$0.accountId]))
            },
            categories: change.categories.map {
                CategoryList(categoryId: $0.categoryId, list: list($0.list, before: categories[$0.categoryId]))
            }
        )
        last = state
        return state
    }

    private func list(_ shape: ListShape, before: ConversationList?) -> ConversationList {
        if let before, before.fingerprint == shape.fingerprint { return before }
        func rows(_ slots: [UInt32]) -> [ConversationSummary] { slots.compactMap { summaries[$0] } }
        return ConversationList(
            fingerprint: shape.fingerprint, pins: rows(shape.pins), rows: rows(shape.rows), archived: rows(shape.archived),
            archive: shape.archive, showsArchiveRow: shape.showsArchiveRow, unread: shape.unread
        )
    }
}

/// Every conversation the lists have shown, by reference, worked out where the lists arrive (off
/// the main thread) so the app looks one up without searching.
///
/// A filtered list leaves conversations out, but one that's open still needs its name and photo:
/// while a filter is on, what's known stays and is only updated. The plain lists hold everything,
/// so they replace it, and conversations left elsewhere go.
nonisolated struct ConversationDirectory: Sendable {
    private(set) var byRef: [ConversationRef: ConversationSummary] = [:]
    /// Every known conversation, newest activity first, as the merged list orders them.
    private(set) var ordered: [ConversationSummary] = []
    /// The plain list this was made from: the same one again changes nothing.
    private var plainFingerprint: UInt64?

    init() {}

    var refs: Set<ConversationRef> { Set(byRef.keys) }

    /// The directory after `state`, and what changed against the one before.
    func updated(with state: ListState) -> (ConversationDirectory, Changes) {
        let together = state.together
        if state.query.isPlain, plainFingerprint == together.fingerprint { return (self, Changes()) }
        let incoming = together.pins + together.rows + together.archived
        var next = ConversationDirectory()
        if state.query.isPlain {
            next.plainFingerprint = together.fingerprint
            next.byRef = Dictionary(incoming.map { ($0.ref, $0) }, uniquingKeysWith: { first, _ in first })
            next.ordered = Self.newestFirst(incoming)
        } else {
            var merged = byRef
            for summary in incoming { merged[summary.ref] = summary }
            // Accounts removed meanwhile take their conversations with them, filter or not.
            let accounts = Set(state.accounts.map(\.accountId))
            merged = merged.filter { accounts.contains($0.key.accountId) }
            next.byRef = merged
            next.ordered = Self.newestFirst(Array(merged.values))
        }
        var changes = Changes()
        for (ref, summary) in next.byRef {
            let old = byRef[ref]
            if old?.version != summary.version { changes.changed.insert(ref) }
            if old?.isUnread == true, !summary.isUnread { changes.nowRead.insert(ref) }
        }
        changes.removed = Set(byRef.keys).subtracting(next.byRef.keys)
        return (next, changes)
    }

    private static func newestFirst(_ summaries: [ConversationSummary]) -> [ConversationSummary] {
        summaries.sorted { $0.timestampMs > $1.timestampMs }
    }

    struct Changes: Sendable, Equatable {
        var changed: Set<ConversationRef> = []
        /// Read here or elsewhere since the last list: their notifications go.
        var nowRead: Set<ConversationRef> = []
        var removed: Set<ConversationRef> = []
    }
}
