import Foundation
import SwiftUI
import XeniaCore

extension ConversationRef {
    nonisolated init(_ summary: ConversationSummary) {
        self.init(accountId: summary.accountId, id: summary.id)
    }
}

extension ConversationSummary {
    nonisolated var ref: ConversationRef { ConversationRef(accountId: accountId, id: id) }

    /// Rooms are drawn as places; chats, even group chats, are drawn as people.
    nonisolated var isRoom: Bool { !isDirect }

    nonisolated var isEncrypted: Bool { encryption.isEncrypted }

    /// Mentions are worth listing only with more than two people in it: with one other person,
    /// every message is to me.
    nonisolated var hasMentionsList: Bool { !isDm && !isInvite && memberCount > 2 }
}

extension EncryptionState {
    nonisolated var isEncrypted: Bool {
        if case .encrypted = self { true } else { false }
    }

    /// Only a conversation known not to be encrypted shows a slashed lock; one still being worked
    /// out shows nothing rather than a guess.
    nonisolated var isKnownUnencrypted: Bool {
        switch self {
        case .notEncrypted, .unavailable: true
        case .encrypted, .unknown: false
        }
    }
}

/// The lock on a conversation's header: a quiet closed lock when it's end-to-end encrypted, an
/// orange slashed lock when it's known not to be, and nothing while that's still being worked out.
struct EncryptionLock: Equatable {
    let isClosed: Bool

    init?(_ state: EncryptionState?) {
        switch state {
        case .encrypted?: isClosed = true
        case .notEncrypted?, .unavailable?: isClosed = false
        case .unknown?, nil: return nil
        }
    }

    static let encryptedSymbol = "lock.fill"
    static let notEncryptedSymbol = "lock.slash.fill"

    var symbol: String { isClosed ? Self.encryptedSymbol : Self.notEncryptedSymbol }
    var tint: Color { isClosed ? .secondary : .orange }
    var label: String { isClosed ? AccountsCopy.encrypted : AccountsCopy.notEncrypted }
}

extension AccountInfo {
    nonisolated var isSignedIn: Bool { state == .signedIn }

    nonisolated var isRestoring: Bool { state == .restoring }

    /// Signed out by its server, or its session couldn't be opened: it waits for Sign In Again.
    nonisolated var needsSignIn: Bool {
        if case .signedOut = state { true } else { false }
    }

    nonisolated var signOutReason: SignOutReason? {
        if case .signedOut(let reason) = state { reason } else { nil }
    }

    var label: AccountLabel {
        AccountLabel(id: id, network: network, title: title, color: color, symbol: symbol, address: address)
    }

    /// What to call it, never empty.
    var displayTitle: String {
        if !title.isEmpty { return title }
        return address ?? AccountsCopy.networkName(network)
    }

    var tint: Color { AccountStyle.color(color) }

    var symbolName: String { AccountStyle.symbol(symbol, network: network) }

    /// Its name in a list or tab: what it's called, else the person's name on it (when no other
    /// account shares it), else its address.
    func listName(among accounts: [AccountInfo]) -> String {
        if !title.isEmpty { return title }
        guard let name = displayName, !name.isEmpty,
              !accounts.contains(where: { $0.id != id && ($0.title.isEmpty ? $0.displayName : $0.title) == name })
        else { return displayTitle }
        return name
    }

    /// Picks the color of the person's own photo when it has none.
    var seed: String { address ?? id }
}

extension AccountLabel {
    var tint: Color { AccountStyle.color(color) }
    var symbolName: String { AccountStyle.symbol(symbol, network: network) }

    var displayTitle: String {
        if !title.isEmpty { return title }
        return address ?? AccountsCopy.networkName(network)
    }
}

extension XeniaCore.Category {
    var tint: Color { AccountStyle.color(color) }
    var symbolName: String { symbol.isEmpty ? AccountStyle.categorySymbols[0] : symbol }
}

/// How accounts and categories are drawn: a color from the same palette as people's, and a
/// symbol the person picks.
enum AccountStyle {
    static func color(_ index: UInt32) -> Color {
        Theme.personColors[Int(index) % Theme.personColors.count]
    }

    static func symbol(_ symbol: String, network: Network) -> String {
        guard symbol.isEmpty else { return symbol }
        return switch network {
        case .matrix: "bubble.left.and.bubble.right.fill"
        case .xmpp: "bubble.left.fill"
        }
    }

    /// The choices for an account's symbol.
    static let accountSymbols = [
        "bubble.left.and.bubble.right.fill", "bubble.left.fill", "briefcase.fill", "house.fill", "person.2.fill",
        "heart.fill", "star.fill", "building.2.fill", "graduationcap.fill", "gamecontroller.fill", "globe",
        "leaf.fill", "book.fill", "hammer.fill", "music.note", "airplane",
    ]

    static let categorySymbols = [
        "square.grid.2x2.fill", "briefcase.fill", "house.fill", "person.2.fill", "heart.fill", "star.fill",
        "building.2.fill", "graduationcap.fill", "gamecontroller.fill", "globe", "leaf.fill", "book.fill",
    ]

    static func symbol(for suggestion: CategorySuggestion) -> String {
        switch suggestion {
        case .work: "briefcase.fill"
        case .personal: "house.fill"
        }
    }
}

extension EnvironmentValues {
    /// The account the views below act for: a conversation's, a list row's, a settings page's.
    /// Photos and files load through it.
    @Entry var accountID: AccountId?
}
