import Foundation
import XeniaCore
import Testing
@testable import Xenia

private let work = "11111111-1111-1111-1111-111111111111"
private let home = "22222222-2222-2222-2222-222222222222"

private func summary(
    _ name: String, account: AccountId = work, version: UInt64 = 1, at timestamp: Int64 = 0, pinned: Bool = false,
    order: Double? = nil, archived: Bool = false, invite: Bool = false, unread: Bool = false, scope: Scope = .chats
) -> ConversationSummary {
    ConversationSummary(
        accountId: account, id: "!\(name):localhost", version: version, name: name, avatarUrl: nil, avatarSeed: name,
        dmUserId: nil, scope: scope, isDirect: scope == .chats, isDm: scope == .chats, encryption: .notEncrypted,
        isPinned: pinned, pinOrder: order, isLowPriority: false, isArchived: archived, isInvite: invite, isPublic: false,
        inviterName: nil, topic: nil, alias: nil, memberCount: 2, unreadCount: unread ? 1 : 0, mentionCount: 0,
        isMarkedUnread: false, isMuted: false, notificationMode: .allMessages, hasOwnNotificationMode: false,
        isUnread: unread, unreadKind: unread ? .unread : .none, pinnedEventIds: [],
        preview: .message(sender: nil, body: .text(text: ""), mentionsMe: false, isOwn: false),
        timestampMs: timestamp, draft: nil, lastSendState: nil, renamesOnlyForMe: false
    )
}

private func state(
    _ conversations: [ConversationSummary], query: ListQuery = .plain, accounts: [AccountId] = [work, home], revision: UInt64 = 1
) -> ListState {
    var content = Hasher()
    for conversation in conversations { content.combine(conversation.ref); content.combine(conversation.version) }
    let together = ConversationList(
        fingerprint: UInt64(bitPattern: Int64(content.finalize())), pins: [], rows: conversations.filter { !$0.isArchived }, archived: conversations.filter(\.isArchived),
        archive: ArchiveSummary(count: 0, unread: 0), showsArchiveRow: false, unread: UnreadCounts(total: 0, chats: 0, rooms: 0)
    )
    return ListState(
        revision: revision, isLoaded: true, query: query, together: together,
        accounts: accounts.map { AccountList(accountId: $0, isLoaded: true, list: .empty) }, categories: []
    )
}

@Suite("List changes")
struct ListMirrorTests {
    private func shape(_ fingerprint: UInt64, rows: [UInt32]) -> ListShape {
        ListShape(
            fingerprint: fingerprint, pins: [], rows: rows, archived: [], archive: ArchiveSummary(count: 0, unread: 0),
            showsArchiveRow: false, unread: UnreadCounts(total: 0, chats: 0, rooms: 0)
        )
    }

    private func change(_ revision: UInt64, _ summaries: [SlotSummary], removed: [UInt32] = [], together: ListShape) -> ListChange {
        ListChange(
            revision: revision, isLoaded: true, query: .plain, summaries: summaries, removed: removed, together: together,
            accounts: [AccountShape(accountId: work, isLoaded: true, list: together)], categories: []
        )
    }

    @Test("Each summary arrives once and fills every list that shows it, until it changes or goes")
    func rebuildsLists() {
        let maya = summary("Maya")
        let sam = summary("Sam", at: 50)
        var mirror = ListMirror()
        let first = mirror.apply(change(1, [SlotSummary(slot: 1, summary: sam), SlotSummary(slot: 2, summary: maya)], together: shape(10, rows: [1, 2])))
        #expect(first.together.rows.map(\.name) == ["Sam", "Maya"])
        #expect(first.accounts.first?.list.rows.map(\.name) == ["Sam", "Maya"])

        let mayaRenamed = summary("Maya Lin", version: 2)
        let second = mirror.apply(change(2, [SlotSummary(slot: 2, summary: mayaRenamed)], removed: [1], together: shape(11, rows: [2])))
        #expect(second.together.rows.map(\.name) == ["Maya Lin"])
    }

    @Test("A change with nothing new still shows the summaries it had")
    func keepsSummaries() {
        var mirror = ListMirror()
        _ = mirror.apply(change(1, [SlotSummary(slot: 1, summary: summary("Maya"))], together: shape(10, rows: [1])))
        let second = mirror.apply(change(2, [], together: shape(10, rows: [1])))
        #expect(second.together.rows.map(\.name) == ["Maya"])
        #expect(second.revision == 2)
    }
}

@Suite("Conversation directory")
struct ConversationDirectoryTests {
    @Test("The plain lists replace what's known, and say what changed, what was read and what went")
    func plainReplaces() {
        let maya = summary("Maya", unread: true)
        let sam = summary("Sam", at: 50)
        let (first, initial) = ConversationDirectory().updated(with: state([maya, sam]))
        #expect(initial.changed == [maya.ref, sam.ref])
        #expect(first.ordered.map(\.name) == ["Sam", "Maya"])

        let mayaRead = summary("Maya", version: 2)
        let (second, changes) = first.updated(with: state([mayaRead]))
        #expect(changes.changed == [maya.ref])
        #expect(changes.nowRead == [maya.ref])
        #expect(changes.removed == [sam.ref])
        #expect(second.byRef[maya.ref]?.isUnread == false)
    }

    @Test("A filtered list keeps what it leaves out, until that conversation's account goes")
    func filterKeeps() {
        let maya = summary("Maya", unread: true)
        let sam = summary("Sam", account: home)
        let (full, _) = ConversationDirectory().updated(with: state([maya, sam]))

        let unread = ListQuery(filter: .unread, kind: nil, text: "")
        let (filtered, changes) = full.updated(with: state([maya], query: unread))
        #expect(filtered.refs == [maya.ref, sam.ref])
        #expect(changes.removed.isEmpty)

        let (afterRemoval, removal) = filtered.updated(with: state([maya], query: unread, accounts: [work]))
        #expect(afterRemoval.refs == [maya.ref])
        #expect(removal.removed == [sam.ref])
    }

    @Test("The same room in two accounts is two entries")
    func sameRoomTwice() {
        let inWork = summary("Book Club")
        let inHome = summary("Book Club", account: home)
        let (directory, _) = ConversationDirectory().updated(with: state([inWork, inHome]))
        #expect(directory.refs.count == 2)
    }
}

@Suite("Snapshot lists")
struct SnapshotListsTests {
    @Test("Arranged pins keep their places, ones never arranged follow by name, nine at most, never invitations")
    func pins() {
        let names = ["Zoe", "alex", "Maya", "Book Club", "Coffee", "Dana", "Eli", "Fran", "Gus", "Hal", "Ivy"]
        var conversations = names.map { summary($0, pinned: true) }
        conversations.append(summary("Aaron"))
        conversations.append(summary("Abby", pinned: true, invite: true))
        conversations.append(summary("Placed", pinned: true, order: 0.5))

        let list = SnapshotLists.list(conversations)

        #expect(list.pins.map(\.name) == ["Placed", "alex", "Book Club", "Coffee", "Dana", "Eli", "Fran", "Gus", "Hal"])
        #expect(list.rows.first?.name == "Abby")
        #expect(list.rows.contains { $0.name == "Ivy" })
    }

    @Test("Archived conversations stay behind the Archived row, and unread counts split by kind")
    func archiveAndCounts() {
        let list = SnapshotLists.list([
            summary("Old", archived: true, unread: true),
            summary("Maya", at: 10, unread: true),
            summary("Design", at: 20, unread: true, scope: .rooms),
        ])
        #expect(list.rows.map(\.name) == ["Design", "Maya"])
        #expect(list.archive == ArchiveSummary(count: 1, unread: 1))
        #expect(list.showsArchiveRow)
        #expect(list.unread == UnreadCounts(total: 2, chats: 1, rooms: 1))
    }
}

@Suite("Badge")
struct BadgeLedgerTests {
    @Test("The badge is every account's count together, and accounts that go stop counting")
    func sums() {
        var ledger = BadgeLedger()
        ledger.set(3, for: work)
        ledger.set(2, for: home)
        #expect(ledger.total == 5)
        ledger.set(0, for: work)
        #expect(ledger.counts == [home: 2])
        ledger.set(4, for: work)
        ledger.keep(only: [work])
        #expect(ledger.total == 4)
    }

    @Test("The app and the notification extension read the same counts")
    func persists() throws {
        let suite = "xenia.tests.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { UserDefaults.standard.removePersistentDomain(forName: suite) }
        var ledger = BadgeLedger()
        ledger.set(7, for: home)
        ledger.save(to: defaults)
        #expect(BadgeLedger.load(from: defaults) == ledger)
    }
}

@Suite("Account tab bar")
struct PillSpanTests {
    @Test("Settled, the pill covers exactly one tab")
    func settled() {
        #expect(PillSpan.span(progress: 0, count: 3, stretches: true) == 0...1)
        #expect(PillSpan.span(progress: 2, count: 3, stretches: true) == 2...3)
    }

    @Test("Mid-swipe it stretches toward the next tab and never past it")
    func stretches() {
        let middle = PillSpan.span(progress: 0.5, count: 3, stretches: true)
        #expect(middle.lowerBound == 0.25)
        #expect(middle.upperBound == 1.75)
        for step in 1..<10 {
            let span = PillSpan.span(progress: CGFloat(step) / 10, count: 2, stretches: true)
            #expect(span.lowerBound >= 0 && span.upperBound <= 2)
            #expect(span.upperBound - span.lowerBound >= 1)
        }
    }

    @Test("With Reduce Motion it slides at one tab wide, and past either end it stays on the end tab")
    func reduceMotionAndRubberBand() {
        #expect(PillSpan.span(progress: 0.5, count: 3, stretches: false) == 0.5...1.5)
        #expect(PillSpan.span(progress: -0.3, count: 3, stretches: true) == 0...1)
        #expect(PillSpan.span(progress: 2.4, count: 3, stretches: true) == 2...3)
    }
}

@Suite("Optimistic changes")
struct PendingChangeTests {
    @Test("A change stays drawn until the core lists it, then it can go")
    func settles() {
        let unread = summary("Maya", unread: true)
        let read = summary("Maya", version: 2)
        let marking = PendingChange(isUnread: false)
        #expect(!marking.isShown(in: unread))
        #expect(marking.isShown(in: read))
    }

    @Test("Leaving is done once the conversation is gone from the lists")
    func leaving() {
        let leaving = PendingChange(isLeaving: true)
        #expect(!leaving.isShown(in: summary("Maya")))
        #expect(leaving.isShown(in: nil))
        #expect(leaving.isHidden)
        #expect(!PendingChange(isPinned: true).isShown(in: nil))
    }
}

@Suite("Timeline changes")
struct TimelineChangeTests {
    @Test("Only rows that were there and are different now count as changed")
    func changedRows() {
        let old: [String: TimelineRow] = ["a": .readMarker(id: "a"), "b": .header(id: "b", timestampMs: 1)]
        let new: [String: TimelineRow] = ["b": .header(id: "b", timestampMs: 2), "c": .start(id: "c")]
        #expect(TimelineEvents.changedRows(from: old, to: new) == ["b"])
        #expect(TimelineEvents.rowID(.start(id: "c")) == "c")
    }
}

@Suite("Organize")
struct OrganizeTests {
    private func category(_ color: UInt32) -> XeniaCore.Category {
        XeniaCore.Category(id: UUID().uuidString, name: "C", color: color, symbol: "folder")
    }

    @Test("A new category gets a color no other has, then they go round")
    func nextColor() {
        #expect(OrganizeChoices.nextColor(after: []) == 4)
        #expect(OrganizeChoices.nextColor(after: [category(4)]) == 2)
        let every = (0..<UInt32(Theme.personColors.count)).map(category)
        #expect(OrganizeChoices.nextColor(after: every) == UInt32(every.count % Theme.personColors.count))
    }

    @Test("Only a conversation known not to be encrypted shows the slashed lock", arguments: [
        (EncryptionState.notEncrypted, true), (.unavailable, true), (.unknown, false), (.encrypted(protocol: .megolm), false),
    ])
    func openLock(state: EncryptionState, shows: Bool) {
        #expect(state.isKnownUnencrypted == shows)
    }
}
