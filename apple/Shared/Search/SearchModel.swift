import Foundation
import Observation
import XeniaCore

/// Someone a directory found, with the account whose directory it was.
nonisolated struct FoundPerson: Hashable, Sendable {
    let account: AccountId
    let person: Person
}

/// A public room a directory found, with the account whose server lists it.
nonisolated struct FoundRoom: Hashable, Sendable {
    let account: AccountId
    let room: DirectoryRoom
}

/// Search everywhere: conversations by name (instant, from memory), people and public rooms in
/// every account's directories, and words in messages across accounts. In one conversation it
/// searches messages only, with filters, back through history this device never downloaded.
@Observable
final class SearchModel {
    var query = ""
    /// Narrows a conversation's search (From, Mentions Me, kinds, dates).
    var filters = SearchFilters.none
    private(set) var conversations: [ConversationSummary] = []
    private(set) var people: [FoundPerson] = []
    private(set) var publicRooms: [FoundRoom] = []
    private(set) var messages: [MessageHit] = []
    private(set) var isSearchingPeople = false
    private(set) var isSearchingMessages = false
    /// The message search has taken long enough to say so: a fast one never flashes a spinner.
    private(set) var showsMessageProgress = false
    private(set) var messagesDone = false
    private(set) var messagesFailed = false
    /// What the message results cover so far: the server's search, how far back a walk got.
    private(set) var coverage = SearchCoverage.none
    /// A long walk through history stopped to ask before reading further.
    private(set) var isPaused = false

    @ObservationIgnored private var search: MessageSearch?
    /// What the open message search is for, so coming back to the same words picks it up
    /// where it stopped instead of starting over.
    @ObservationIgnored private var searchKey: Key?
    @ObservationIgnored private var generation = 0
    /// One batch at a time per query: the last row appearing again mustn't ask twice.
    @ObservationIgnored private var loadingGeneration: Int?
    /// Results to gather before stopping; scrolling to the end asks for more.
    @ObservationIgnored private var wanted = SearchModel.page
    /// Batches in a row that found nothing new, for pausing a walk that's reading a long history
    /// for little.
    @ObservationIgnored private var emptyBatches = 0
    @ObservationIgnored private var progressDelay: Task<Void, Never>?

    private struct Key: Equatable {
        let term: String
        let scope: SearchScope
        let filters: SearchFilters
    }

    private static let page = 30
    /// A pause in typing this long starts the slower searches.
    private static let debounce = Duration.milliseconds(150)
    /// A search still going after this long shows that it is.
    private static let progressAfter = Duration.milliseconds(400)
    /// Batches in a row with nothing new before a search that doesn't walk history is done.
    private static let emptyBatchesBeforeDone = 3
    /// About 20,000 messages read without a match before asking to go on.
    private static let emptyBatchesBeforePause = 25

    var trimmed: String { query.trimmingCharacters(in: .whitespacesAndNewlines) }

    /// Words or filters: something to look for.
    var hasCriteria: Bool { trimmed.count >= 2 || !filters.isEmpty }

    /// Nothing found and nothing still looking. One letter only matches names, so it can be
    /// empty too. A failed message search says so in its own section instead.
    var isEmptyResult: Bool {
        !trimmed.isEmpty && conversations.isEmpty && people.isEmpty && publicRooms.isEmpty && messages.isEmpty
            && !isSearchingPeople && !isSearchingMessages && !messagesFailed
    }

    /// Runs after each change to the query or filters; waits for a pause in typing before the
    /// slower parts. `conversation` narrows it to one conversation: then only messages are searched.
    func run(model: AppModel, conversation: ConversationRef? = nil) async {
        generation += 1
        let current = generation
        let term = trimmed
        let isEverywhere = conversation == nil
        let searchable = model.accounts(where: \.messageSearch).map(\.id)
        let scope: SearchScope = conversation.map { .conversation(conversation: $0) } ?? .accounts(accounts: searchable, kind: nil)
        if term.isEmpty || !isEverywhere {
            conversations = []
        } else {
            let found = await ConversationMatch.matching(model.allConversations, term: term)
            guard current == generation else { return }
            conversations = found
        }
        // Filters only narrow one conversation's search; everywhere, words lead.
        let filters = isEverywhere ? SearchFilters.none : filters
        let key = Key(term: term, scope: scope, filters: filters)
        // Back from a result, or the panel reopened: the same search, carried on.
        if key == searchKey, search != nil, !messagesFailed {
            await gather()
            return
        }
        search?.cancel()
        search = nil
        messages = []
        messagesDone = false
        messagesFailed = false
        coverage = .none
        isPaused = false
        wanted = Self.page
        emptyBatches = 0
        searchKey = nil
        guard term.count >= 2 || (!isEverywhere && !filters.isEmpty) else {
            people = []
            publicRooms = []
            isSearchingPeople = false
            setSearchingMessages(false)
            return
        }
        isSearchingPeople = isEverywhere
        setSearchingMessages(true)
        do {
            try await Task.sleep(for: Self.debounce)
        } catch {
            return
        }
        guard current == generation else { return }
        let messenger = model.messenger
        let peopleAccounts = isEverywhere ? model.accounts(where: \.peopleSearch).map(\.id) : []
        let directories = isEverywhere ? model.accounts(where: \.publicDirectory).compactMap { account in
            model.matrix(account.id).map { (account.id, $0) }
        } : []
        async let foundPeople = Self.people(term, accounts: peopleAccounts, messenger: messenger)
        async let foundRooms = Self.rooms(term, directories: directories)
        async let opened = try? messenger.searchMessages(query: term, scope: scope, filters: filters)
        let (peopleResult, roomsResult, searchResult) = await (foundPeople, foundRooms, opened)
        guard current == generation else { return }
        let known = Set(model.allConversations.compactMap { room in room.dmUserId.map { "\(room.accountId)|\($0)" } })
        // People you already chat with show as conversations; the directory adds everyone else.
        people = peopleResult.filter { !known.contains("\($0.account)|\($0.person.userId)") }
        // Rooms you're in show as conversations already.
        publicRooms = roomsResult.filter { !$0.room.isJoined }
        isSearchingPeople = false
        search = searchResult
        searchKey = searchResult == nil ? nil : key
        if searchResult == nil {
            messagesFailed = true
            setSearchingMessages(false)
        } else {
            await gather()
        }
    }

    /// Every account's directory at once, each account's matches in its order.
    private static func people(_ term: String, accounts: [AccountId], messenger: Messenger) async -> [FoundPerson] {
        await withTaskGroup(of: (Int, [FoundPerson]).self) { group in
            for (index, account) in accounts.enumerated() {
                group.addTask {
                    let found = (try? await messenger.searchPeople(accountId: account, query: term)) ?? []
                    return (index, found.map { FoundPerson(account: account, person: $0) })
                }
            }
            var results: [(Int, [FoundPerson])] = []
            for await result in group { results.append(result) }
            return results.sorted { $0.0 < $1.0 }.flatMap(\.1)
        }
    }

    private static func rooms(_ term: String, directories: [(AccountId, MatrixAccount)]) async -> [FoundRoom] {
        await withTaskGroup(of: (Int, [FoundRoom]).self) { group in
            for (index, entry) in directories.enumerated() {
                let (account, matrix) = entry
                group.addTask {
                    let found = (try? await matrix.publicRooms(query: term)) ?? []
                    return (index, found.map { FoundRoom(account: account, room: $0) })
                }
            }
            var results: [(Int, [FoundRoom])] = []
            for await result in group { results.append(result) }
            return results.sorted { $0.0 < $1.0 }.flatMap(\.1)
        }
    }

    /// The end of the results came into view: look for more.
    func loadMoreMessages() async {
        guard !isPaused else { return }
        wanted = messages.count + Self.page
        await gather()
    }

    /// Goes on reading a long history after a pause.
    func keepSearching() async {
        isPaused = false
        emptyBatches = 0
        await gather()
    }

    /// Asks for batches until there are `wanted` results, the sources run out, or a walk has
    /// read a long way without finding anything.
    private func gather() async {
        guard let search, loadingGeneration != generation else { return }
        let current = generation
        loadingGeneration = current
        defer { if loadingGeneration == current { loadingGeneration = nil } }
        setSearchingMessages(true)
        // Only while someone's looking: a closed search mustn't keep reading history. (Swift's
        // cancellation doesn't reach the core; each batch is one bounded step of it.)
        while !messagesDone, messages.count < wanted, !isPaused, current == generation, !Task.isCancelled {
            do {
                let batch = try await search.nextBatch()
                guard current == generation else { return }
                if let batch {
                    let seen = Set(messages.map { $0.accountId + $0.eventId })
                    let fresh = batch.filter { !seen.contains($0.accountId + $0.eventId) }
                    if fresh.isEmpty {
                        emptyBatches += 1
                    } else {
                        emptyBatches = 0
                        // Sources answer out of step: keep the whole list best first.
                        messages = await Self.ranked(messages + fresh)
                        guard current == generation else { return }
                    }
                } else {
                    messagesDone = true
                }
                coverage = await search.coverage()
                guard current == generation else { return }
                if !messagesDone, emptyBatches >= Self.emptyBatchesBeforePause {
                    isPaused = true
                }
                // Only a walk hands back empty batches worth asking again for, batch after batch.
                if !coverage.walksHistory, emptyBatches >= Self.emptyBatchesBeforeDone {
                    messagesDone = true
                }
            } catch {
                guard current == generation else { return }
                messagesFailed = true
                messagesDone = true
            }
        }
        setSearchingMessages(false)
    }

    private func setSearchingMessages(_ searching: Bool) {
        isSearchingMessages = searching
        progressDelay?.cancel()
        guard searching else {
            showsMessageProgress = false
            return
        }
        guard !showsMessageProgress else { return }
        progressDelay = Task { [weak self] in
            try? await Task.sleep(for: Self.progressAfter)
            guard !Task.isCancelled, let self, self.isSearchingMessages else { return }
            self.showsMessageProgress = true
        }
    }

    @concurrent
    static func ranked(_ hits: [MessageHit]) async -> [MessageHit] {
        hits.sorted(by: MessageHit.isRankedBefore)
    }
}

/// Conversations whose name, address or person matches typed words, newest first, worked out off
/// the main thread.
nonisolated enum ConversationMatch {
    @concurrent
    static func matching(_ conversations: [ConversationSummary], term: String) async -> [ConversationSummary] {
        filter(conversations, term: term)
    }

    static func filter(_ conversations: [ConversationSummary], term: String) -> [ConversationSummary] {
        let typed = normalizeForSearch(text: term)
        guard !typed.isEmpty else { return [] }
        return conversations.filter { room in
            !room.isInvite && [room.name, room.alias, room.dmUserId].contains { field in
                field.map { normalizeForSearch(text: $0).contains(typed) } ?? false
            }
        }
    }
}

extension MessageHit {
    /// Best first: the better answer to the words, then the newer message.
    nonisolated static func isRankedBefore(_ a: MessageHit, _ b: MessageHit) -> Bool {
        a.score != b.score ? a.score > b.score : a.timestampMs > b.timestampMs
    }
}

extension SearchFilters {
    static let none = SearchFilters(senders: [], mentionsMe: false, kinds: [], afterMs: nil, beforeMs: nil)

    var isEmpty: Bool { self == .none }
}

extension SearchCoverage {
    static let none = SearchCoverage(
        includesServer: false, walksHistory: false, searchedBackToMs: nil, reachedStart: false, historyFailed: false
    )
}
