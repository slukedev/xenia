import Foundation
import XeniaCore
import UserNotifications

/// How a new message reads as a notification, the same whether the app posts it while running or
/// the notification extension builds it from a push.
enum NotificationContent {
    static let category = "xenia.message"
    /// The conversation a notification is about, as a `ConversationRef.key`. Also its thread, so
    /// the same room in two accounts groups apart.
    nonisolated static let conversationKey = "conversation"

    /// The conversation a notification leads to. Notifications from before accounts name only
    /// a room; `account` is then the first Matrix account's.
    nonisolated static func conversation(in info: [AnyHashable: Any], account: String? = nil) -> ConversationRef? {
        if let key = info[conversationKey] as? String, let ref = ConversationRef(key: key) { return ref }
        guard let room = info["roomID"] as? String, let account else { return nil }
        return ConversationRef(accountId: account, id: room)
    }

    /// The preferences that shape a notification, read from the defaults both processes share.
    struct Preferences {
        var showPreviews = true
        var sounds = true
        var mentionsTimeSensitive = true
        var roomsNotifyForAll = true

        static var current: Preferences {
            let defaults = AppGroup.defaults
            func read(_ key: String) -> Bool { defaults.object(forKey: "xenia.pref.\(key)") as? Bool ?? true }
            return Preferences(
                showPreviews: read("showPreviews"),
                sounds: read("sounds"),
                mentionsTimeSensitive: read("mentionsTimeSensitive"),
                roomsNotifyForAll: read("roomsNotifyForAll")
            )
        }
    }

    static func make(_ message: IncomingMessage, preferences: Preferences) -> UNMutableNotificationContent {
        let content = UNMutableNotificationContent()
        if preferences.showPreviews {
            content.title = message.roomName
            if !message.isDirect, let sender = message.senderName {
                content.subtitle = sender
            }
            content.body = Copy.preview(of: message.body, sender: message.senderName)
        } else {
            content.title = String(localized: "Xenia")
            content.body = String(localized: "New Message")
        }
        let conversation = ConversationRef(accountId: message.accountId, id: message.roomId).key
        content.threadIdentifier = conversation
        content.categoryIdentifier = category
        var info: [String: Any] = [
            conversationKey: conversation, "roomID": message.roomId, "isDirect": message.isDirect, "timestampMs": message.timestampMs,
        ]
        if let eventID = message.eventId { info["eventID"] = eventID }
        // With previews off, nothing in the notification says who wrote.
        if preferences.showPreviews {
            if let senderID = message.senderId { info["senderID"] = senderID }
            if let name = message.senderFullName { info["senderName"] = name }
        }
        content.userInfo = info
        content.sound = preferences.sounds ? .default : nil
        if message.isPing && preferences.mentionsTimeSensitive {
            content.interruptionLevel = .timeSensitive
            content.relevanceScore = 1
        }
        return content
    }
}

extension NotificationContent {
    /// Marks a push that had nothing to show (see the notification extension).
    nonisolated static let placeholderKey = "xeniaPlaceholder"

    /// Takes away the placeholders pushes left behind. Off the caller's thread: on the Mac, reaching
    /// the notification center from the extension while the system waits for it to start stalls
    /// it until the system gives up on it.
    nonisolated static func removePlaceholders() {
        Task.detached {
            let center = UNUserNotificationCenter.current()
            let delivered = await center.deliveredNotifications()
            let ids = delivered
                .filter { $0.request.content.userInfo[placeholderKey] as? Bool == true }
                .map(\.request.identifier)
            if !ids.isEmpty { center.removeDeliveredNotifications(withIdentifiers: ids) }
        }
    }
}

