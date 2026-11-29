import XeniaCore
import SwiftUI

/// What New Message holds while it's open: who it's to, from which account, the group's name and
/// the first message. Inputs survive a failed send, so trying again is one click.
@Observable
final class NewMessageModel {
    /// The accounts that can start something, in the order Settings lists them.
    private(set) var accounts: [AccountInfo]
    /// Opened as New Group: one person still makes a group, and its name shows from the start.
    let startsAsGroup: Bool

    private(set) var fromID: AccountId?
    private(set) var recipients: [Recipient] = []
    /// What's typed in the To line. The view calls `queryChanged()` after each change.
    var query = ""
    var groupName = ""
    var text = ""
    /// Photos and files pasted into the message field, sent once the conversation opens.
    let staged = StagedAttachments()

    /// People from the chats already on this device, most recent first.
    private(set) var known: [Recipient] = []
    private(set) var directory: [Recipient] = []
    private(set) var isSearching = false
    /// The + button's list: recent people while nothing is typed.
    var isBrowsing = false
    /// The suggestion Return takes, moved with the arrow keys.
    var highlighted = 0
    /// The token Backspace selected, before a second Backspace removes it.
    var selectedToken: Recipient.ID?

    private(set) var isSending = false
    var error: String?
    /// Counts failed sends, so the error line can move each time one fails.
    private(set) var failures = 0
    /// Made by a send that failed after it: trying again only sends.
    private var created: (target: ComposeTarget, ref: ConversationRef)?

    init(accounts: [AccountInfo], from: AccountId?, startsAsGroup: Bool, known: [Recipient] = []) {
        self.startsAsGroup = startsAsGroup
        self.accounts = accounts
        self.known = known
        fromID = accounts.first { $0.id == from }?.id ?? accounts.first?.id
    }

    /// The accounts that can: chats for New Message, groups for New Group.
    convenience init(model: AppModel, from: AccountId?, startsAsGroup: Bool) {
        self.init(accounts: Self.eligible(in: model, asGroup: startsAsGroup), from: from, startsAsGroup: startsAsGroup)
    }

    static func eligible(in model: AppModel, asGroup: Bool) -> [AccountInfo] {
        model.accounts { asGroup ? $0.groups : $0.directChats || $0.groups }
    }

    /// Accounts signed in or out while the sheet is open (one still opening at launch, say).
    func update(accounts new: [AccountInfo]) {
        guard new.map(\.id) != accounts.map(\.id) else { return }
        accounts = new
        if !new.contains(where: { $0.id == fromID }), let first = new.first?.id {
            fromID = first
            recipients.removeAll { $0.account != first }
            existing = nil
        } else if new.isEmpty {
            fromID = nil
        }
    }

    // MARK: Derived

    var from: AccountInfo? { accounts.first { $0.id == fromID } }

    var network: Network { from?.network ?? .matrix }

    var showsFrom: Bool { accounts.count > 1 }

    var target: ComposeTarget {
        ComposeTarget(addresses: recipients.map(\.address), asGroup: startsAsGroup)
    }

    /// The From account can make a group: its network can, and for XMPP its server hosts them.
    var canMakeGroups: Bool {
        from?.capabilities.groups == true && from?.capabilities.groupServiceAvailable == true
    }

    /// Only for a new group the server can make; an existing one keeps its own name.
    var showsGroupName: Bool { (startsAsGroup || recipients.count > 1) && canMakeGroups && existing == nil }

    /// A full address typed in, and the account it would go from.
    var typed: Recipient? {
        let locked = recipients.first?.account
        let order = ([from].compactMap { $0 } + accounts.filter { $0.id != fromID })
            .filter { locked == nil || $0.id == locked }
        for account in order {
            if let address = RecipientInput.address(query, network: account.network) {
                return Recipient(account: account.id, address: address)
            }
        }
        return nil
    }

    var suggestions: [Recipient] {
        guard !query.trimmingCharacters(in: .whitespaces).isEmpty || isBrowsing else { return [] }
        let ranked = RecipientSuggestions.rank(query: query, known: known, directory: directory, chosen: recipients, from: fromID)
        guard let typed, !ranked.contains(where: { $0.id == typed.id }), !recipients.contains(where: { $0.id == typed.id }) else {
            return ranked
        }
        // Still being typed, an address can already read as a whole one ("@maya:local"): people
        // it matches come first, so Return takes the person and not the fragment.
        return ranked.isEmpty ? [typed] : ranked + [typed]
    }

    /// One plain sentence under the To line, when something stands in the way.
    var note: String? {
        if target.isGroup, !canMakeGroups, existing == nil { return Copy.noGroupService }
        let term = query.trimmingCharacters(in: .whitespaces)
        guard term.count >= 2, !isSearching, suggestions.isEmpty else { return nil }
        // Already in the To line: nothing's wrong with what's typed.
        let needle = normalizeForSearch(text: term)
        if recipients.contains(where: { normalizeForSearch(text: $0.name).contains(needle) || normalizeForSearch(text: $0.address).contains(needle) }) {
            return nil
        }
        if let locked = recipients.first?.account,
           accounts.contains(where: { $0.id != locked && RecipientInput.address(term, network: $0.network) != nil }),
           let account = accounts.first(where: { $0.id == locked }) {
            return ComposeCopy.sameAccount(account.displayTitle)
        }
        return ComposeCopy.fullAddress(network)
    }

    var hasText: Bool { !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    /// A message to send, or for a group, nothing yet: a group can start empty and be named first.
    /// Send, or with nothing written, Create (a group) or Open (one person's chat, as Messages
    /// opens it): the message is never required.
    var canSend: Bool {
        guard !isSending, from != nil else { return false }
        switch target {
        case .nobody: return typed != nil
        case .direct: return true
        case .group: return canMakeGroups || existing != nil
        }
    }

    /// What the button does while nothing is written yet; nil once there's a message to send.
    var startTitle: String? {
        guard !hasText, staged.isEmpty else { return nil }
        switch target {
        case .nobody: return typed == nil ? nil : ComposeCopy.open
        case .direct: return ComposeCopy.open
        case .group: return existing == nil ? ComposeCopy.create : ComposeCopy.open
        }
    }

    /// The conversation with exactly the people in the To line, when there is one: its messages
    /// show below, and Send goes there instead of starting another.
    private(set) var existing: ConversationRef?

    /// What the lookup for `existing` asks: the people, by the account they're in. Nil when
    /// there's nothing to look up (no one yet, or one person in a sheet opened as New Group).
    var lookup: ConversationLookup? {
        guard let account = fromID else { return nil }
        switch target {
        case .nobody: return nil
        case .direct(let address): return ConversationLookup(account: account, people: [address])
        case .group(let addresses): return addresses.count > 1 ? ConversationLookup(account: account, people: addresses) : nil
        }
    }

    /// The answer for `lookup`, if it's still the question.
    func found(_ ref: ConversationRef?, for asked: ConversationLookup) {
        guard asked == lookup else { return }
        existing = ref
    }

    // MARK: Editing the To line

    func setFrom(_ id: AccountId) {
        guard id != fromID, accounts.contains(where: { $0.id == id }) else { return }
        fromID = id
        recipients.removeAll { $0.account != id }
        directory = []
        created = nil
        existing = nil
    }

    func add(_ person: Recipient) {
        guard !recipients.contains(where: { $0.id == person.id }) else { return }
        if recipients.isEmpty, person.account != fromID { setFrom(person.account) }
        guard person.account == fromID else { return }
        recipients.append(person)
        query = ""
        isBrowsing = false
        selectedToken = nil
        created = nil
        existing = nil
    }

    /// People added by their address alone, whose names the server may know.
    var unnamed: [Recipient] { recipients.filter { $0.name == $0.address } }

    /// A name found for someone already in the To line.
    func named(_ person: Recipient, _ found: Person) {
        guard let index = recipients.firstIndex(where: { $0.id == person.id }) else { return }
        let renamed = Recipient(found, account: person.account)
        if renamed.name != person.name { recipients[index] = renamed }
    }

    func remove(_ person: Recipient) {
        recipients.removeAll { $0.id == person.id }
        if selectedToken == person.id { selectedToken = nil }
        created = nil
        existing = nil
    }

    /// Return or a comma: the highlighted suggestion, else a typed address. False when nothing
    /// typed could be anyone.
    @discardableResult
    func commit() -> Bool {
        let shown = suggestions
        if shown.indices.contains(highlighted) {
            add(shown[highlighted])
            return true
        }
        if let typed {
            add(typed)
            return true
        }
        return false
    }

    /// Backspace in the empty To field: selects the last token, then removes it, as in Mail.
    func backspace() -> Bool {
        guard query.isEmpty, let last = recipients.last else { return false }
        if selectedToken == last.id {
            remove(last)
        } else {
            selectedToken = last.id
        }
        return true
    }

    func moveHighlight(by step: Int) -> Bool {
        let count = suggestions.count
        guard count > 0 else { return false }
        highlighted = min(max(highlighted + step, 0), count - 1)
        return true
    }

    /// A comma or semicolon turns what's before it into tokens.
    func queryChanged() {
        highlighted = 0
        if !query.isEmpty { selectedToken = nil }
        let (finished, rest) = RecipientInput.split(query)
        guard !finished.isEmpty else { return }
        var unmatched: [String] = []
        for part in finished {
            query = part
            if !commit() { unmatched.append(part) }
        }
        // What couldn't become anyone stays, to be fixed.
        query = (unmatched + [rest]).filter { !$0.isEmpty }.joined(separator: ", ")
    }

    // MARK: Loading

    func setKnown(from conversations: [ConversationSummary]) {
        let ids = Set(accounts.map(\.id))
        known = conversations.compactMap { room in
            guard ids.contains(room.accountId), room.isDm, !room.isInvite, let user = room.dmUserId else { return nil }
            return Recipient(account: room.accountId, address: user, name: room.name, avatarUrl: room.avatarUrl)
        }
    }

    /// The From account's directory, a moment after typing stops.
    func searchDirectory(messenger: Messenger) async {
        let term = query.trimmingCharacters(in: .whitespaces)
        guard term.count >= 2, let from, from.capabilities.peopleSearch, typed == nil else {
            directory = []
            isSearching = false
            return
        }
        isSearching = true
        defer { if !Task.isCancelled { isSearching = false } }
        do {
            try await Task.sleep(for: .milliseconds(250))
            let found = try await messenger.searchPeople(accountId: from.id, query: term)
            guard !Task.isCancelled, term == query.trimmingCharacters(in: .whitespaces), from.id == fromID else { return }
            directory = found.filter { $0.userId != from.address }.map { Recipient($0, account: from.id) }
        } catch {
            guard !Task.isCancelled else { return }
            directory = []
        }
    }

    // MARK: Sending

    /// Opens or makes the conversation, sends the first message in it, and hands it over to open.
    func send(messenger: Messenger, open: @escaping (ConversationRef) -> Void) {
        if recipients.isEmpty, let typed { add(typed) }
        guard canSend, let account = from?.id else { return }
        let target = target
        let people: [String]
        switch target {
        case .nobody: return
        case .direct(let address): people = [address]
        case .group(let addresses): people = addresses
        }
        let name = target.isGroup ? groupName.trimmingCharacters(in: .whitespacesAndNewlines) : nil
        let body = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let made = existing ?? (created?.target == target ? created?.ref : nil)
        isSending = true
        error = nil
        Task {
            do {
                let message = body.isEmpty ? nil : composeMessage(text: body, mentions: [])
                if let made {
                    if let message { try await messenger.sendMessage(conversation: made, message: message) }
                    open(made)
                    return
                }
                let started = try await messenger.startConversation(accountId: account, userIds: people, name: name, firstMessage: message)
                created = (target, started.conversation)
                // Made, but the message didn't go: sending again (the same button) only sends.
                if let message, !started.sent {
                    try await messenger.sendMessage(conversation: started.conversation, message: message)
                }
                open(started.conversation)
            } catch XeniaError.Unsupported {
                fail(Copy.noGroupService)
            } catch {
                fail(Copy.error(error))
            }
        }
    }
}

/// Who New Message looks for an existing conversation with.
nonisolated struct ConversationLookup: Hashable, Sendable {
    let account: AccountId
    let people: [String]
}

extension NewMessageModel {
    private func fail(_ message: String) {
        error = message
        failures += 1
        isSending = false
    }
}

#if DEBUG
extension NewMessageModel {
    /// Previews: a send under way, or one that failed.
    func stage(sending: Bool, error: String? = nil) {
        isSending = sending
        self.error = error
    }
}
#endif
