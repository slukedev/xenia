import Foundation
import XeniaCore

/// The conversations the share sheet offers, as the app last listed them, so the sheet shows them
/// at once while it opens the accounts. Names, addresses and photos' addresses only, never what
/// was said; kept in the App Group, which the share extension reads.
nonisolated enum ShareTargetCache {
    struct Saved: Codable, Equatable, Sendable {
        struct Account: Codable, Equatable, Sendable {
            var id: String
            var network: String
            var title: String
            var color: UInt32
            var symbol: String
            var address: String?
        }

        struct Target: Codable, Equatable, Sendable {
            var accountId: String
            var id: String
            var name: String
            var avatarUrl: String?
            var avatarSeed: String
            var isDirect: Bool
            var dmUserId: String?
            var timestampMs: Int64
        }

        var accounts: [Account]
        var targets: [Target]
    }

    static var url: URL? {
        AppGroup.containerURL?.appending(path: "share-targets.json", directoryHint: .notDirectory)
    }

    /// What the app's lists hold, as share targets: joined conversations, newest first.
    static func make(_ snapshot: ListSnapshot) -> Saved {
        let accounts = snapshot.accounts.map { entry in
            Saved.Account(
                id: entry.account.id, network: entry.account.network == .xmpp ? "xmpp" : "matrix",
                title: entry.account.title, color: entry.account.color, symbol: entry.account.symbol,
                address: entry.account.address
            )
        }
        let targets = snapshot.accounts.flatMap(\.conversations)
            .filter { !$0.isInvite }
            .sorted { $0.timestampMs > $1.timestampMs }
            .map { room in
                Saved.Target(
                    accountId: room.accountId, id: room.id, name: room.name, avatarUrl: room.avatarUrl,
                    avatarSeed: room.avatarSeed, isDirect: room.isDirect, dmUserId: room.dmUserId,
                    timestampMs: room.timestampMs
                )
            }
        return Saved(accounts: accounts, targets: targets)
    }

    static func save(_ saved: Saved, to url: URL? = url) {
        guard let url, let data = try? JSONEncoder().encode(saved) else { return }
        #if os(iOS)
        try? data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        #else
        try? data.write(to: url, options: .atomic)
        #endif
    }

    static func load(from url: URL? = url) -> Saved? {
        guard let url, let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(Saved.self, from: data)
    }

    static func remove(at url: URL? = url) {
        guard let url else { return }
        try? FileManager.default.removeItem(at: url)
    }
}

extension ShareTargetCache.Saved {
    nonisolated func without(accounts removed: Set<String>) -> Self {
        Self(accounts: accounts.filter { !removed.contains($0.id) }, targets: targets.filter { !removed.contains($0.accountId) })
    }

    nonisolated var shareTargets: [ShareTarget] {
        targets.map {
            ShareTarget(
                accountId: $0.accountId, id: $0.id, name: $0.name, avatarUrl: $0.avatarUrl, avatarSeed: $0.avatarSeed,
                isDirect: $0.isDirect, dmUserId: $0.dmUserId, timestampMs: $0.timestampMs
            )
        }
    }

    nonisolated var accountLabels: [AccountLabel] {
        accounts.map {
            AccountLabel(
                id: $0.id, network: $0.network == "xmpp" ? .xmpp : .matrix, title: $0.title, color: $0.color,
                symbol: $0.symbol, address: $0.address
            )
        }
    }
}
