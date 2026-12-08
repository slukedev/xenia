import Foundation
import XeniaCore

/// Someone in the To line or among the suggestions, in the account that would message them.
nonisolated struct Recipient: Hashable, Identifiable, Sendable {
    let account: AccountId
    let address: String
    let name: String
    let avatarUrl: String?

    var id: String { account + "\n" + address }

    init(account: AccountId, address: String, name: String? = nil, avatarUrl: String? = nil) {
        self.account = account
        self.address = address
        let trimmed = name?.trimmingCharacters(in: .whitespaces) ?? ""
        self.name = trimmed.isEmpty ? address : trimmed
        self.avatarUrl = avatarUrl
    }

    init(_ person: Person, account: AccountId) {
        self.init(account: account, address: person.userId, name: person.displayName, avatarUrl: person.avatarUrl)
    }
}

/// What New Message sends to, from the people in its To line.
nonisolated enum ComposeTarget: Equatable, Sendable {
    case nobody
    /// One person: their chat, opened or started.
    case direct(String)
    /// Several people, or one when the sheet was opened as New Group.
    case group([String])

    init(addresses: [String], asGroup: Bool) {
        switch addresses.count {
        case 0: self = .nobody
        case 1 where !asGroup: self = .direct(addresses[0])
        default: self = .group(addresses)
        }
    }

    var isGroup: Bool {
        if case .group = self { true } else { false }
    }
}

/// Reading what's typed in the To line.
nonisolated enum RecipientInput {
    /// A complete address as `network` writes them, tidied (`maya:matrix.org` gains its `@`, XMPP
    /// addresses lose a resource and their case), or nil while it isn't one.
    static func address(_ text: String, network: Network) -> String? {
        parseAddress(network: network, input: text)
    }

    /// Commas and semicolons end an address, as in Mail's To line: what comes before them, and
    /// the rest still being typed.
    static func split(_ text: String) -> (finished: [String], rest: String) {
        let separators: Set<Character> = [",", ";", "\n"]
        guard text.contains(where: separators.contains) else { return ([], text) }
        var parts = text.split(omittingEmptySubsequences: false, whereSeparator: separators.contains).map(String.init)
        let rest = parts.removeLast()
        let finished = parts.map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        return (finished, String(rest.drop { $0 == " " }))
    }
}

/// The suggestions under the To line.
nonisolated enum RecipientSuggestions {
    /// People already chatted with whose name or address matches, the From account's first; then
    /// the directory's. With someone in the To line, only their account's, since one conversation
    /// can't span two. With nothing typed, the most recent few (the + button's list).
    static func rank(
        query: String,
        known: [Recipient],
        directory: [Recipient],
        chosen: [Recipient],
        from: AccountId?,
        limit: Int = 30
    ) -> [Recipient] {
        let term = normalizeForSearch(text: query.trimmingCharacters(in: .whitespaces))
        let locked = chosen.first?.account
        let taken = Set(chosen.map(\.id))
        var seen = Set<String>()
        func keep(_ person: Recipient) -> Bool {
            if let locked, person.account != locked { return false }
            return !taken.contains(person.id) && seen.insert(person.id).inserted
        }
        let matching = term.isEmpty ? known : known.filter {
            normalizeForSearch(text: $0.name).contains(term) || normalizeForSearch(text: $0.address).contains(term)
        }
        let mine = matching.filter { $0.account == from }
        let others = matching.filter { $0.account != from }
        let ranked = (mine + others + directory.filter { $0.account == from }).filter(keep)
        return Array(ranked.prefix(limit))
    }
}
