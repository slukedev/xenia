import Foundation
import XeniaCore
@preconcurrency import UserNotifications

/// A delivered notification, as the sweeps see it.
nonisolated struct DeliveredNote: Sendable, Equatable {
    let id: String
    /// The conversation's key (`ConversationRef.key`).
    let thread: String
    /// When the message was sent; a push the extension couldn't word doesn't say.
    let sentMs: Int64?
    let deliveredMs: Int64
}

/// The notifications in Notification Center: the system's in the app, a list in tests.
nonisolated protocol DeliveredNotifications: Sendable {
    func delivered() async -> [DeliveredNote]
    func remove(_ ids: [String])
}

nonisolated struct SystemDeliveredNotifications: DeliveredNotifications {
    func delivered() async -> [DeliveredNote] {
        await UNUserNotificationCenter.current().deliveredNotifications().map { notification in
            let content = notification.request.content
            return DeliveredNote(
                id: notification.request.identifier,
                thread: content.threadIdentifier,
                sentMs: (content.userInfo["timestampMs"] as? NSNumber)?.int64Value,
                deliveredMs: Int64(notification.date.timeIntervalSince1970 * 1000)
            )
        }
    }

    func remove(_ ids: [String]) {
        guard !ids.isEmpty else { return }
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: ids)
    }
}

/// Which delivered notifications go once their messages are read, here or on another device.
nonisolated enum NotificationSweep {
    /// Notifications of read conversations, for messages no newer than what the conversation
    /// last had when it was read. `readUpTo` is each read conversation's latest activity. A push
    /// the extension couldn't word goes only if it arrived by then: its message was sent before.
    static func read(_ delivered: [DeliveredNote], readUpTo: [String: Int64]) -> [String] {
        delivered.filter { note in
            guard let latest = readUpTo[note.thread] else { return false }
            return (note.sentMs ?? note.deliveredMs) <= latest
        }.map(\.id)
    }

    static func inConversations(_ delivered: [DeliveredNote], keys: Set<String>) -> [String] {
        delivered.filter { keys.contains($0.thread) }.map(\.id)
    }

    static func inAccounts(_ delivered: [DeliveredNote], accounts: Set<AccountId>) -> [String] {
        delivered.filter { note in
            ConversationRef(key: note.thread).map { accounts.contains($0.accountId) } ?? false
        }.map(\.id)
    }

    /// Each read conversation's latest activity, by its notifications' thread.
    static func readUpTo(_ conversations: [ConversationSummary]) -> [String: Int64] {
        Dictionary(
            conversations.filter { !$0.isUnread }.map { (ConversationRef(accountId: $0.accountId, id: $0.id).key, $0.timestampMs) },
            uniquingKeysWith: max
        )
    }
}
