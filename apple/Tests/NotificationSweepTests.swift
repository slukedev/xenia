import Foundation
import Testing
import XeniaCore
@testable import Xenia

struct NotificationSweepTests {
    private static let maya = ConversationRef(accountId: "11111111-1111-1111-1111-111111111111", id: "!maya:example.org").key
    private static let team = ConversationRef(accountId: "11111111-1111-1111-1111-111111111111", id: "!team:example.org").key
    private static let other = ConversationRef(accountId: "22222222-2222-2222-2222-222222222222", id: "sam@example.org").key

    private static func note(_ id: String, _ thread: String, sent: Int64?, delivered: Int64 = 0) -> DeliveredNote {
        DeliveredNote(id: id, thread: thread, sentMs: sent, deliveredMs: delivered)
    }

    @Test("Read conversations lose the notifications of messages they had when read, not newer ones")
    func readUpToTheReadPoint() {
        let delivered = [
            Self.note("old", Self.maya, sent: 1_000),
            Self.note("at", Self.maya, sent: 2_000),
            Self.note("newer", Self.maya, sent: 3_000),
            Self.note("unread", Self.team, sent: 1_000),
        ]
        let gone = NotificationSweep.read(delivered, readUpTo: [Self.maya: 2_000])
        #expect(gone == ["old", "at"])
    }

    @Test("A push the extension couldn't word goes only if it arrived by the read point")
    func unwordedPushes() {
        let delivered = [
            Self.note("before", Self.maya, sent: nil, delivered: 8_000),
            // Moments after the read point: a new message, still unread.
            Self.note("after", Self.maya, sent: nil, delivered: 12_000),
        ]
        #expect(NotificationSweep.read(delivered, readUpTo: [Self.maya: 10_000]) == ["before"])
    }

    @Test("Clearing a conversation or an account touches nothing else")
    func conversationsAndAccounts() {
        let delivered = [
            Self.note("a", Self.maya, sent: 1),
            Self.note("b", Self.team, sent: 1),
            Self.note("c", Self.other, sent: 1),
            Self.note("d", "not a conversation", sent: 1),
        ]
        #expect(NotificationSweep.inConversations(delivered, keys: [Self.team]) == ["b"])
        #expect(NotificationSweep.inAccounts(delivered, accounts: ["11111111-1111-1111-1111-111111111111"]) == ["a", "b"])
    }
}
