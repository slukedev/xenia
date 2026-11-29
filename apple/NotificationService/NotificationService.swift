import Foundation
import OSLog
import XeniaCore
import UserNotifications

/// Turns a push (a room and an event ID, nothing more) into a notification: opens the app's
/// session from the shared stores, fetches and decrypts the message with the core, and words it
/// as the app would. If that can't finish in time, the push shows as "New Message".
final class NotificationService: UNNotificationServiceExtension, @unchecked Sendable {
    private let lock = NSLock()
    private var contentHandler: ((UNNotificationContent) -> Void)?
    private var fallback: UNMutableNotificationContent?
    private var work: Task<Void, Never>?

    private static let log = Logger(subsystem: "dev.xenia.matrix", category: "push")

    // Whether the system gets as far as making the extension: on the Mac it has been launching
    // the process and then giving up on it before any push arrived here.
    override init() {
        super.init()
        setLogSink(sink: CoreLog())
        Self.log.notice("Extension started")
    }

    override func didReceive(_ request: UNNotificationRequest, withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void) {
        Self.log.notice("Push received")
        let fallback = Self.fallbackContent(for: request)
        lock.withLock {
            self.contentHandler = contentHandler
            self.fallback = fallback
        }
        let info = request.content.userInfo
        if info["network"] as? String == "xmpp" {
            handleXMPP(request, fallback: fallback)
            return
        }
        guard let roomID = info["room_id"] as? String, let eventID = info["event_id"] as? String else {
            finish(with: fallback)
            return
        }
        let pushedBadge = request.content.badge
        let pushedCount = (info["unread_count"] as? NSNumber)?.intValue
        let account = Self.account(of: request)
        let work = Task { [self] in
            guard let account else {
                // No account here any more (removed since the push was sent): nothing to show.
                if let fallback = lock.withLock({ self.fallback }) {
                    finish(quietly: Self.placeholder(fallback))
                }
                return
            }
            let outcome = await Decoders.shared.describe(account: account, roomID: roomID, eventID: eventID)
            // The server counts conversations with unread notifications; ones flagged unread by
            // hand it can't see, and the app's own badge counts them.
            let flagged = await Decoders.shared.flaggedUnread(account: account, except: roomID)
            let badge = Self.badge(account: account, pushed: pushedBadge?.intValue, count: pushedCount, flagged: flagged)
            // A new object rather than a change to the one the time limit may be handing over.
            lock.withLock {
                self.fallback = self.fallback.map { fallback in Self.copy(fallback) { $0.badge = badge } }
            }
            Self.log.notice("Push handled: \(outcome.name, privacy: .public)")
            switch outcome {
            case .show(let pushed, let media):
                let preferences = NotificationContent.Preferences.current
                let worded = NotificationContent.make(pushed.message, preferences: preferences)
                worded.badge = badge
                if pushed.isQuiet {
                    finish(quietly: worded)
                } else {
                    // If the photos run out the clock, the decrypted words still show.
                    lock.withLock { self.fallback = worded }
                    finish(with: await NotificationExtras.finish(worded, message: pushed.message, preferences: preferences, media: media))
                }
            case .hide:
                if let fallback = lock.withLock({ self.fallback }) { finish(quietly: Self.placeholder(fallback)) }
            case .signedOut:
                // A pusher the server still has from before this account was signed out or
                // removed: nothing of it here is unread.
                let rest = Self.badge(account: account, pushed: nil, count: 0, flagged: 0)
                if let fallback = lock.withLock({ self.fallback }) {
                    finish(quietly: Self.placeholder(fallback) { $0.badge = rest })
                }
            case .fallback:
                if let fallback = lock.withLock({ self.fallback }) { finish(with: fallback) }
            }
        }
        lock.withLock { self.work = work }
    }

    /// An XMPP push names only its account: the extension connects, catches up and shows what
    /// arrived, each message its own notification, worded as the app words them. If the app
    /// holds the account (it shows the messages itself) or nothing new came, the push lands
    /// quietly as "New Message" under the account's name, for the app to take away.
    private func handleXMPP(_ request: UNNotificationRequest, fallback: UNMutableNotificationContent) {
        let label = pushAccount(secrets: AppEnvironment.secretStore(), payloadAccountId: request.content.userInfo["account_id"] as? String)
        let titled = Self.copy(fallback) { content in
            guard let label else { return }
            content.title = label.title.isEmpty ? label.address ?? content.title : label.title
            content.threadIdentifier = label.id
        }
        lock.withLock { self.fallback = titled }
        // The task reads the titled fallback back through the lock: it belongs to this object
        // now, which the time limit can hand over at any moment.
        let work = Task { [self] in
            let titled = lock.withLock { self.fallback } ?? UNMutableNotificationContent()
            guard let label, label.network == .xmpp else {
                finish(quietly: Self.placeholder(titled))
                return
            }
            let outcome = await Decoders.shared.fetch(account: label.id)
            Self.log.notice("XMPP push handled: \(outcome.name, privacy: .public)")
            switch outcome {
            case .messages(let messages, let media):
                let preferences = NotificationContent.Preferences.current
                let worded = messages.map { pushed in
                    let content = NotificationContent.make(pushed.message, preferences: preferences)
                    if pushed.isQuiet {
                        content.interruptionLevel = .passive
                        content.sound = nil
                    }
                    return (pushed, content)
                }
                guard let last = worded.last else {
                    finish(quietly: Self.placeholder(titled))
                    return
                }
                let (newest, newestContent) = last
                // The newest is this push's own notification; the ones before it are added
                // beside it, oldest first.
                lock.withLock { self.fallback = newestContent }
                for (pushed, content) in worded.dropLast() {
                    let finished = await NotificationExtras.finish(content, message: pushed.message, preferences: preferences, media: media)
                    let added = UNNotificationRequest(identifier: UUID().uuidString, content: finished, trigger: nil)
                    try? await UNUserNotificationCenter.current().add(added)
                }
                if newest.isQuiet {
                    finish(quietly: newestContent)
                } else {
                    finish(with: await NotificationExtras.finish(newestContent, message: newest.message, preferences: preferences, media: media))
                }
            case .gaveUp, .nothing, .signedOut:
                finish(quietly: Self.placeholder(titled))
            case .fallback:
                finish(with: titled)
            }
        }
        lock.withLock { self.work = work }
    }

    /// Without Apple's filtering entitlement an extension can't drop a push: empty content shows
    /// the push's own placeholder. So until Xenia has it, a push that shouldn't alert lands in
    /// Notification Center without a banner, sound or lighting the screen.
    private func finish(quietly content: UNMutableNotificationContent) {
        if Self.canSilencePushes {
            // Nothing shows, but the badge still follows (cleared after signing out, say).
            let silent = UNMutableNotificationContent()
            silent.badge = content.badge
            finish(with: silent)
        } else {
            finish(with: Self.copy(content) {
                $0.interruptionLevel = .passive
                $0.sound = nil
            })
        }
    }

    /// A changed copy: the stored fallback can be handed over by the time limit at any moment,
    /// so it's never changed in place.
    private static func copy(
        _ content: UNMutableNotificationContent,
        _ change: (UNMutableNotificationContent) -> Void
    ) -> UNMutableNotificationContent {
        let copy = (content.mutableCopy() as? UNMutableNotificationContent) ?? UNMutableNotificationContent()
        change(copy)
        return copy
    }

    /// A push with nothing to show (a reaction, an edit, a read elsewhere) still has to show
    /// something until Xenia can silence pushes. It's marked, so the next push and the app take
    /// it away again rather than leaving "New Message" piling up in Notification Center.
    private static func placeholder(
        _ content: UNMutableNotificationContent,
        _ change: (UNMutableNotificationContent) -> Void = { _ in }
    ) -> UNMutableNotificationContent {
        copy(content) {
            $0.userInfo[NotificationContent.placeholderKey] = true
            change($0)
        }
    }

    /// `XENIA_CAN_SILENCE_PUSHES`: on once Apple grants the extension
    /// `com.apple.developer.usernotifications.filtering`.
    private static let canSilencePushes = Bundle.main.object(forInfoDictionaryKey: "XeniaCanSilencePushes") as? String == "YES"

    override func serviceExtensionTimeWillExpire() {
        Self.log.error("Ran out of time; showing the fallback")
        let (work, fallback) = lock.withLock { (self.work, self.fallback) }
        work?.cancel()
        if let fallback { finish(with: fallback) }
    }

    /// Hands the content over once: the task and the time limit can both try.
    private func finish(with content: UNNotificationContent) {
        let handler: ((UNNotificationContent) -> Void)? = lock.withLock {
            let handler = contentHandler
            contentHandler = nil
            return handler
        }
        guard let handler else { return }
        handler(content)
        // Only once the notification is handed over: placeholders from earlier pushes go.
        NotificationContent.removePlaceholders()
    }

    /// The account a push is for: the one its payload names, or for a pusher registered before
    /// Xenia had accounts, the first Matrix account. Nil when it's no longer on this device.
    private static func account(of request: UNNotificationRequest) -> AccountId? {
        let named = request.content.userInfo["account_id"] as? String
        return pushAccount(secrets: AppEnvironment.secretStore(), payloadAccountId: named)?.id
    }

    /// The app's badge after this push. One account's server counts its own unread
    /// conversations and sets the badge itself while it's the only account; with several, each
    /// push brings its account's count, kept apart from the others', and the badge is their sum.
    /// Conversations flagged unread by hand are the app's own, so they're added on top.
    private static func badge(account: AccountId, pushed: Int?, count: Int?, flagged: Int) -> NSNumber? {
        let defaults = AppGroup.defaults
        var ledger = BadgeLedger.load(from: defaults)
        if let pushed {
            ledger.set(pushed + flagged, for: account)
            ledger.save(to: defaults)
            return NSNumber(value: pushed + flagged)
        }
        guard let count else { return nil }
        ledger.set(count + flagged, for: account)
        ledger.save(to: defaults)
        return NSNumber(value: ledger.total)
    }

    private static func fallbackContent(for request: UNNotificationRequest) -> UNMutableNotificationContent {
        let content = (request.content.mutableCopy() as? UNMutableNotificationContent) ?? UNMutableNotificationContent()
        content.title = String(localized: "Xenia")
        content.subtitle = ""
        content.body = String(localized: "New Message")
        content.categoryIdentifier = NotificationContent.category
        if !NotificationContent.Preferences.current.sounds { content.sound = nil }
        if let roomID = request.content.userInfo["room_id"] as? String {
            content.userInfo["roomID"] = roomID
            if let account = account(of: request) {
                let key = ConversationRef(accountId: account, id: roomID).key
                content.threadIdentifier = key
                content.userInfo[NotificationContent.conversationKey] = key
            } else {
                content.threadIdentifier = roomID
            }
        }
        return content
    }
}

/// What to do with a push.
private enum Outcome: @unchecked Sendable {
    case show(PushedMessage, NotificationMedia)
    /// My own message, deleted, or filtered by the push rules.
    case hide
    /// The push's account isn't signed in on this device.
    case signedOut
    /// Couldn't decode in time: "New Message".
    case fallback

    /// For the log: which way it went, never what the message said.
    var name: String {
        switch self {
        case .show: "shown"
        case .hide: "hidden"
        case .signedOut: "signed out"
        case .fallback: "failed"
        }
    }
}

/// What to do with an XMPP push, which names no message.
private enum XMPPOutcome: Sendable {
    /// What arrived, oldest first.
    case messages([PushedMessage], NotificationMedia)
    /// The app holds the account's session: it shows the messages itself.
    case gaveUp
    /// Nothing that should notify.
    case nothing
    case signedOut
    /// Couldn't connect or catch up in time.
    case fallback

    var name: String {
        switch self {
        case .messages(let messages, _): "\(messages.count) shown"
        case .gaveUp: "app holds the session"
        case .nothing: "nothing new"
        case .signedOut: "signed out"
        case .fallback: "failed"
        }
    }
}

/// One session per account per extension process, reused by the pushes it handles and opened
/// again when the account's saved session changes (signed in again). Opening is shared: a push
/// that arrives while the first is still opening an account's stores waits for that, rather than
/// opening them a second time.
private actor Decoders {
    static let shared = Decoders()

    private struct Opened {
        let decoder: PushDecoder
        /// The saved session it was opened with.
        let session: String
    }

    private var decoders: [AccountId: Opened] = [:]
    private var opening: [AccountId: (session: String, task: Task<PushDecoder?, Error>)] = [:]

    /// The extension has about 24 MB: a picture past this would get it killed, and the plain
    /// alert iOS shows then ignores a quiet or hidden conversation.
    private static let mediaLimit: UInt64 = 3_000_000

    private static func fits(_ data: Data?) -> Data? {
        data.flatMap { $0.count <= mediaLimit ? $0 : nil }
    }

    func flaggedUnread(account: AccountId, except roomID: String) -> Int {
        Int(decoders[account]?.decoder.flaggedUnreadRooms(exceptRoomId: roomID) ?? 0)
    }

    /// What identifies an account's saved session: its own key, or the key from before accounts
    /// while the app hasn't moved it yet.
    private static func session(of account: AccountId, secrets: SecretStore) -> String? {
        secrets.load(key: AppEnvironment.sessionKey + "." + account) ?? secrets.load(key: AppEnvironment.sessionKey)
    }

    private func decoder(for account: AccountId, session: String, secrets: SecretStore) async throws -> PushDecoder? {
        if let opened = decoders[account], opened.session == session { return opened.decoder }
        if let opening = opening[account], opening.session == session { return try await opening.task.value }
        decoders[account] = nil
        let task = Task {
            try await openPushDecoder(
                config: AppEnvironment.clientConfig(forExtension: true, srvResolver: SrvLookup()), secrets: secrets,
                extension: .service, accountId: account
            )
        }
        opening[account] = (session, task)
        defer { if opening[account]?.session == session { opening[account] = nil } }
        let opened = try await task.value
        decoders[account] = opened.map { Opened(decoder: $0, session: session) }
        return opened
    }

    /// What an XMPP account received since it last caught up.
    func fetch(account: AccountId) async -> XMPPOutcome {
        let secrets = AppEnvironment.secretStore()
        guard let session = Self.session(of: account, secrets: secrets) else {
            decoders[account] = nil
            return .signedOut
        }
        do {
            guard let decoder = try await decoder(for: account, session: session, secrets: secrets) else { return .signedOut }
            let roomsNotifyForAll = NotificationContent.Preferences.current.roomsNotifyForAll
            let fetched = try await decoder.fetchNewMessages(roomsNotifyForAll: roomsNotifyForAll)
            if fetched.gaveUp { return .gaveUp }
            guard !fetched.messages.isEmpty else { return .nothing }
            return .messages(fetched.messages, NotificationMedia(
                avatar: { url, size in Self.fits(try? await decoder.loadAvatar(mxcUrl: url, sizePx: size, maxBytes: Self.mediaLimit)) },
                picture: { source in
                    let side = NotificationExtras.picturePixels
                    return Self.fits(try? await decoder.loadThumbnail(source: source, widthPx: side, heightPx: side, maxBytes: Self.mediaLimit))
                }
            ))
        } catch {
            let kind = String(describing: error).prefix { $0 != "(" }
            Logger(subsystem: "dev.xenia.matrix", category: "push")
                .error("Couldn't fetch an XMPP push: \(kind, privacy: .public) \(String(describing: error), privacy: .private)")
            return .fallback
        }
    }

    func describe(account: AccountId, roomID: String, eventID: String) async -> Outcome {
        let secrets = AppEnvironment.secretStore()
        guard let session = Self.session(of: account, secrets: secrets) else {
            decoders[account] = nil
            return .signedOut
        }
        do {
            guard let decoder = try await decoder(for: account, session: session, secrets: secrets) else { return .signedOut }
            let roomsNotifyForAll = NotificationContent.Preferences.current.roomsNotifyForAll
            guard let pushed = try await decoder.describe(roomId: roomID, eventId: eventID, roomsNotifyForAll: roomsNotifyForAll) else {
                return .hide
            }
            return .show(pushed, NotificationMedia(
                avatar: { mxc, size in Self.fits(try? await decoder.loadAvatar(mxcUrl: mxc, sizePx: size, maxBytes: Self.mediaLimit)) },
                picture: { source in
                    let side = NotificationExtras.picturePixels
                    return Self.fits(try? await decoder.loadThumbnail(source: source, widthPx: side, heightPx: side, maxBytes: Self.mediaLimit))
                }
            ))
        } catch {
            // The kind of failure is safe to keep; its details may name rooms or people.
            let kind = String(describing: error).prefix { $0 != "(" }
            Logger(subsystem: "dev.xenia.matrix", category: "push")
                .error("Couldn't describe a push: \(kind, privacy: .public) \(String(describing: error), privacy: .private)")
            return .fallback
        }
    }
}
