import Foundation
import ImageIO
import Intents
import LocalAuthentication
import Observation
import OSLog
import SwiftUI
import XeniaCore

/// The share sheet's state: the session opened from the app's stores, the conversations to choose
/// from, what's being shared, and the send.
@Observable
final class ShareModel {
    enum Phase: Equatable {
        case opening, locked, signedOut, failed, ready
    }

    private(set) var phase = Phase.opening
    private(set) var targets: [ShareTarget] = []
    /// Every account the conversations come from, to say which each is in when there are several.
    private(set) var accounts: [AccountLabel] = []
    var query = ""
    /// The chosen conversation, as a `ConversationRef.key`.
    var selectedID: String?
    var comment = ""
    /// Nil while the shared items are still being read.
    private(set) var content: SharedContent?
    private(set) var sendsLater = false
    private(set) var isSending = false
    private(set) var progress: Double = 0
    /// A send that failed, worded.
    var failure: String?
    private(set) var avatars: [String: PlatformImage] = [:]
    /// Bumped when the share went, for the haptic.
    private(set) var sentCount = 0

    /// Called once: true when everything was sent (or handed to the app), false when cancelled.
    @ObservationIgnored var onFinish: ((Bool) -> Void)?
    private var session: ShareSession?
    @ObservationIgnored private var pending: (key: String, share: PendingShare)?
    @ObservationIgnored private var sendTask: Task<Void, Never>?
    @ObservationIgnored private var suggestedID: String?

    private static let log = Logger(subsystem: "dev.xenia.matrix", category: "share")

    var shown: [ShareTarget] {
        let trimmed = query.trimmingCharacters(in: .whitespaces)
        return trimmed.isEmpty ? targets : filterShareTargets(targets: targets, query: trimmed)
    }

    nonisolated static func key(_ target: ShareTarget) -> String {
        ConversationRef(accountId: target.accountId, id: target.id).key
    }

    /// The account a conversation is in, named only when there are several.
    func account(of target: ShareTarget) -> AccountLabel? {
        guard accounts.count > 1 else { return nil }
        return accounts.first { $0.id == target.accountId }
    }

    var selected: ShareTarget? {
        targets.first { Self.key($0) == selectedID }
    }

    /// The accounts are open: until then the cached list shows, and nothing can go yet.
    var isLive: Bool { session != nil }

    var canSend: Bool {
        phase == .ready && isLive && selected != nil && !isSending && !(content?.pieces.isEmpty ?? true)
    }

    /// Whether the app can take over a failed share. An XMPP account sends from here or not at
    /// all: only one process can hold its session, and the app sends from its own composer.
    var canSendLater: Bool {
        guard let target = selected else { return false }
        return network(of: target) != .xmpp
    }

    private func network(of target: ShareTarget) -> Network? {
        accounts.first { $0.id == target.accountId }?.network
    }

    /// Once something has gone, the share can't change: trying again sends the rest of it.
    var isCommitted: Bool { isSending || pending != nil }

    /// Opens the session and reads what's shared, side by side.
    func start(items: [NSExtensionItem], intent: INIntent?) {
        suggestedID = (intent as? INSendMessageIntent)?.conversationIdentifier
        selectedID = suggestedID
        Task {
            let content = await SharedContent.load(items)
            self.content = content
            sendsLater = !content.pieces.isEmpty && !sharesFromExtension(items: content.items)
        }
        if AppGroup.isAppLockOn {
            phase = .locked
            unlock()
        } else {
            Task { await open() }
        }
    }

    /// The conversations as the app last listed them, shown at once; the live list replaces them
    /// once the accounts are open.
    private func showCached() async {
        guard targets.isEmpty, let saved = await Self.loadCache(), !saved.targets.isEmpty else { return }
        guard session == nil else { return }
        accounts = saved.accountLabels
        targets = suggestedFirst(saved.shareTargets)
        phase = .ready
    }

    @concurrent
    private static func loadCache() async -> ShareTargetCache.Saved? {
        ShareTargetCache.load()
    }

    /// A suggestion the system offered goes first, already chosen.
    private func suggestedFirst(_ list: [ShareTarget]) -> [ShareTarget] {
        var list = list
        if let suggestedID, let index = list.firstIndex(where: { Self.key($0) == suggestedID || $0.id == suggestedID }) {
            if selectedID == nil || selectedID == suggestedID { selectedID = Self.key(list[index]) }
            list.insert(list.remove(at: index), at: 0)
        }
        return list
    }

    func unlock() {
        Task {
            let context = LAContext()
            do {
                guard try await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: ShareCopy.unlockReason) else { return }
                phase = .opening
                await open()
            } catch {
                // Cancelled, or no passcode: the lock's message stays, with its button.
            }
        }
    }

    private func open() async {
        let clock = ContinuousClock()
        let started = clock.now
        await showCached()
        Self.log.notice("Cached list in \((clock.now - started).milliseconds, privacy: .public) ms")
        do {
            guard let session = try await openShareSession(
                config: AppEnvironment.clientConfig(forExtension: true, srvResolver: SrvLookup()),
                secrets: AppEnvironment.secretStore()
            ) else {
                phase = .signedOut
                return
            }
            self.session = session
            let opened = clock.now - started
            let live = await session.conversations()
            Self.log.notice("Opened in \(opened.milliseconds, privacy: .public) ms, listed in \((clock.now - started - opened).milliseconds, privacy: .public) ms")
            accounts = session.accounts()
            targets = suggestedFirst(live)
            // A choice made from the cached list stays, if the conversation is still there.
            if let selectedID, !targets.contains(where: { Self.key($0) == selectedID }) { self.selectedID = nil }
            phase = .ready
        } catch {
            Self.log.error("Couldn't open the session: \(String(describing: error), privacy: .private)")
            phase = .failed
        }
    }

    func avatar(for target: ShareTarget, pixels: Int) async {
        guard let url = target.avatarUrl, avatars[url] == nil, let session else { return }
        guard let data = try? await session.loadAvatar(accountId: target.accountId, mxcUrl: url, sizePx: UInt32(pixels)),
              let image = await Self.decode(data, pixels: pixels) else { return }
        avatars[url] = image
    }

    /// Decoded at the size it's drawn: a server may send a photo far larger than asked for, and
    /// the extension's memory is small.
    @concurrent
    private static func decode(_ data: Data, pixels: Int) async -> sending PlatformImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: max(pixels, 1),
        ]
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return nil }
        #if os(macOS)
        return NSImage(cgImage: image, size: .zero)
        #else
        return UIImage(cgImage: image)
        #endif
    }

    func send() {
        guard canSend, let session, let target = selected, let content else { return }
        failure = nil
        let share: PendingShare
        if let pending, pending.key == Self.key(target) {
            share = pending.share
        } else {
            do {
                share = try session.prepare(conversation: ConversationRef(accountId: target.accountId, id: target.id), items: content.items, comment: comment)
            } catch {
                failure = Copy.error(error)
                return
            }
            pending = (Self.key(target), share)
        }
        isSending = true
        sendTask = Task {
            let watcher = Task {
                while !Task.isCancelled {
                    progress = share.progress()
                    try? await Task.sleep(for: .milliseconds(100))
                }
            }
            defer { watcher.cancel() }
            do {
                let outcome = try await share.send()
                progress = 1
                switch outcome {
                case .sent where !AppGroup.isAppLockOn:
                    // 360 px, as the share sheet's suggestions want; the row's small copy isn't enough.
                    let face = if let url = target.avatarUrl {
                        try? await session.loadAvatar(accountId: target.accountId, mxcUrl: url, sizePx: 360)
                    } else { Data?.none }
                    Self.donate(target, face: face)
                case .sent: break
                case .handedOff: OutboxSignal.post()
                }
                finish(sent: true)
            } catch {
                if Task.isCancelled { return }
                Self.log.error("Couldn't share: \(String(describing: error), privacy: .private)")
                isSending = false
                // Nothing went yet: the choice and the message can still change.
                if share.nothingSent() { pending = nil }
                // An XMPP account that can't connect from here is most often busy in the app.
                if network(of: target) == .xmpp, case .ServerUnreachable? = error as? XeniaError {
                    failure = ShareCopy.accountBusy
                } else {
                    failure = Copy.error(error)
                }
            }
        }
    }

    /// After a failure: what's left goes to the app, which sends it when it next opens.
    func sendLater() {
        guard let share = pending?.share else { return }
        Task {
            do {
                try await share.handOff()
                OutboxSignal.post()
                finish(sent: true)
            } catch {
                failure = Copy.error(error)
            }
        }
    }

    func cancel() {
        sendTask?.cancel()
        finish(sent: false)
    }

    private func finish(sent: Bool) {
        if sent { sentCount += 1 }
        let content = content
        let finish = onFinish
        onFinish = nil
        Task {
            // Long enough to feel the send land.
            if sent { try? await Task.sleep(for: .milliseconds(250)) }
            finish?(sent)
            if let content { SharedContent.remove(content) }
        }
    }

    /// Tells the system who was shared to, so the share sheet suggests the conversation next
    /// time. Names, IDs and the face shown here, as the app's own donations.
    private static func donate(_ target: ShareTarget, face: Data?) {
        let image = face.map { INImage(imageData: $0) }
        let recipients = target.dmUserId.map { id in
            [INPerson(
                personHandle: INPersonHandle(value: id, type: .unknown),
                nameComponents: nil,
                displayName: target.name,
                image: image,
                contactIdentifier: nil,
                customIdentifier: id
            )]
        }
        let intent = INSendMessageIntent(
            recipients: recipients,
            outgoingMessageType: .outgoingMessageText,
            content: nil,
            speakableGroupName: target.dmUserId == nil ? INSpeakableString(spokenPhrase: target.name) : nil,
            conversationIdentifier: key(target),
            serviceName: nil,
            sender: nil,
            attachments: nil
        )
        #if os(iOS)
        if target.dmUserId == nil, let image {
            intent.setImage(image, forParameterNamed: \.speakableGroupName)
        }
        #endif
        let interaction = INInteraction(intent: intent, response: nil)
        interaction.direction = .outgoing
        interaction.groupIdentifier = key(target)
        Task {
            do {
                try await interaction.donate()
            } catch {
                log.error("Couldn't donate a share: \(String(describing: error), privacy: .private)")
            }
        }
    }
}

private extension Duration {
    var milliseconds: Int64 { components.seconds * 1000 + components.attoseconds / 1_000_000_000_000_000 }
}
