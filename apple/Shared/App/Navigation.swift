import Foundation
import Observation
import XeniaCore

/// A place in the app a conversation list can lead to.
enum Route: Hashable {
    case conversation(ConversationRef)
    /// A conversation opened at one message (from search).
    case message(ConversationRef, eventID: String)
    case info(ConversationRef)
    /// Words in one conversation.
    case search(ConversationRef)
    /// A list's archived conversations.
    case archived(ListSource)
}

/// A thread, by its conversation and the message that started it.
struct ThreadRef: Hashable, Identifiable {
    let conversation: ConversationRef
    let root: String

    var id: String { conversation.key + "|" + root }
}

/// A menu bar command for the conversation or sidebar on screen (Mac).
enum MenuRequest: Equatable {
    case findInSidebar
    /// ⌘F with the conversation's search already open: back to its field.
    case findInConversation
    case tapback
    case jumpToLatest
    case leave
}

/// Files dropped on a conversation's row in the sidebar (Mac), for it to send once it's open.
struct DroppedFiles: Equatable {
    let conversation: ConversationRef
    let urls: [URL]
}

/// What the Mac's sidebar lists: every account, a category, an account, or one kind in an account.
enum SidebarItem: Hashable {
    case all
    case category(String)
    case account(AccountId)
    case accountKind(AccountId, Scope)

    var source: ListSource {
        switch self {
        case .all: .together
        case .category(let id): .category(id)
        case .account(let id), .accountKind(let id, _): .account(id)
        }
    }

    /// Chats or Rooms, for an account's own items; nil shows both.
    var kind: Scope? {
        if case .accountKind(_, let kind) = self { kind } else { nil }
    }

    var accountID: AccountId? { source.accountID }

    /// An account's Chats or Rooms: a page of one kind, not a filter.
    var isKindPage: Bool {
        if case .accountKind = self { true } else { false }
    }

    var key: String {
        switch self {
        case .all: "all"
        case .category(let id): "category:" + id
        case .account(let id): "account:" + id
        case .accountKind(let id, let kind): (kind == .chats ? "chats:" : "rooms:") + id
        }
    }

    init?(key: String) {
        func rest(_ prefix: String) -> String? {
            key.hasPrefix(prefix) ? String(key.dropFirst(prefix.count)) : nil
        }
        if key == "all" {
            self = .all
        } else if let id = rest("category:") {
            self = .category(id)
        } else if let id = rest("account:") {
            self = .account(id)
        } else if let id = rest("chats:") {
            self = .accountKind(id, .chats)
        } else if let id = rest("rooms:") {
            self = .accountKind(id, .rooms)
        } else {
            return nil
        }
    }
}

/// Where the person is: the list on screen, the open conversation, and the sheets.
@Observable
final class Navigation {
    enum Sheet: Identifiable, Hashable {
        /// A new chat; the account is chosen in the sheet when there are several.
        case newMessage(AccountId?)
        case newGroup(AccountId?)
        case browseRooms(AccountId?)
        case settings
        case addPeople(ConversationRef)
        case addAccount
        case signInAgain(AccountId)
        /// Create Account on an XMPP server, from an invitation link or code.
        case createXMPPAccount(SignUpPrefill)
        /// A conversation's encryption devices (Mac, from the lock's popover).
        case encryptionDevices(ConversationRef)

        var id: Self { self }
    }

    // iPhone: one stack, over the list (and the account pages).
    var path: [Route] = []
    /// Together: the category its buttons narrow the list to; nil shows every account.
    var category: String?
    /// By Account: the account whose page shows.
    var page: AccountId?

    // Mac: the sidebar's item and the conversation beside it. Each item remembers its own
    // selection, so going back to an account returns to where you were in it.
    var sidebar: SidebarItem = .all {
        didSet {
            guard sidebar != oldValue else { return }
            selected = selections[sidebar]
            isShowingArchive = false
        }
    }
    /// The sidebar shows the list's archived conversations in its place (Mac).
    var isShowingArchive = false
    var selected: ConversationRef? {
        didSet { selections[sidebar] = selected }
    }
    private var selections: [SidebarItem: ConversationRef] = [:]
    /// The thread open over its conversation, as Messages opens inline replies.
    var thread: ThreadRef?
    /// Where on screen the thread was opened from (its "Replies" button), for it to grow out of.
    @ObservationIgnored var threadOrigin: CGPoint?
    /// The conversation whose list of threads is showing.
    var threadsConversation: ConversationRef?
    /// The conversation whose mentions of me are listed (Mac, in a popover from the toolbar).
    var mentionsConversation: ConversationRef?
    /// The conversation being searched (Mac, beside it, so results scroll it in place).
    var searchConversation: ConversationRef?
    /// The open thread hides its conversation (iPhone, and a narrow Mac window). Beside it, the
    /// conversation stays in view and keeps marking what arrives as read.
    var threadCoversConversation = true
    /// A message to scroll to and highlight in the selected conversation (Mac).
    var focusedEventID: String?
    /// Whether the window's sidebar shows, for View > Show Sidebar's title (Mac).
    var sidebarShown = true
    /// The conversation whose Details are showing (Mac, in a popover from the toolbar).
    var detailsConversation: ConversationRef?
    /// Carried out once by the view that owns it, then cleared. It goes through here rather
    /// than the focused scene so the menu bar works wherever the keyboard focus is: the message
    /// field, the timeline or the sidebar.
    var menuRequest: MenuRequest?
    var droppedFiles: DroppedFiles?
    /// Photos and files New Message had waiting, sent by the conversation it opened once it's ready.
    @ObservationIgnored var handedAttachments: (conversation: ConversationRef, outgoing: [StagedAttachments.Outgoing])?
    /// A conversation just started from New Message, whose message field takes the keyboard once
    /// the sheet is gone. Taken and cleared by its composer.
    var composerFocus: ConversationRef?
    /// Search Everything opens with these words (⌘K, or Siri and Spotlight's "Search in Xenia").
    /// Taken and cleared by the view that shows it: the palette on the Mac, the list's search on iPhone.
    var everythingQuery: String?

    var sheet: Sheet?

    /// Which category an account is in, from the model, so opening a conversation can leave a
    /// category that doesn't show it.
    @ObservationIgnored var categoryOfAccount: (AccountId) -> String? = { _ in nil }

    /// The conversation on screen, for notifications (don't banner what's already showing).
    var openConversation: ConversationRef? {
        #if os(macOS)
        return selected
        #else
        return path.last?.conversation
        #endif
    }

    /// Opens a conversation from anywhere: a notification, search, a link, a new chat.
    func open(_ ref: ConversationRef, eventID: String? = nil, kind: Scope? = nil) {
        // Whatever sheet or thread was up would cover the conversation.
        sheet = nil
        thread = nil
        composerFocus = nil
        threadsConversation = nil
        mentionsConversation = nil
        detailsConversation = nil
        // Another conversation's search would sit beside the wrong one.
        if searchConversation != ref { searchConversation = nil }
        // The list on screen moves to one that shows it.
        if let category, categoryOfAccount(ref.accountId) != category { self.category = nil }
        page = ref.accountId
        #if os(macOS)
        switch sidebar {
        case .all:
            break
        case .category(let id):
            if categoryOfAccount(ref.accountId) != id { sidebar = .all }
        case .account(let id):
            if id != ref.accountId { sidebar = .all }
        case .accountKind(let id, let shown):
            if id != ref.accountId {
                sidebar = .all
            } else if let kind, kind != shown {
                sidebar = .account(id)
            }
        }
        selected = ref
        focusedEventID = eventID
        #else
        let route: Route = eventID.map { .message(ref, eventID: $0) } ?? .conversation(ref)
        path = [route]
        #endif
    }

    /// By Account on the Mac: the account's page takes the list column and the conversation open
    /// beside it stays, as an iPhone page leaves the conversation pushed over it.
    func showPage(_ id: AccountId) {
        if page != id { page = id }
        let item = SidebarItem.account(id)
        guard sidebar != item else { return }
        let open = selected
        let remembered = selections[item]
        sidebar = item
        selected = open
        selections[item] = remembered
    }

    /// The files dropped on this conversation's row, handed over once.
    func takeDroppedFiles(for ref: ConversationRef) -> [URL] {
        guard let dropped = droppedFiles, dropped.conversation == ref else { return [] }
        droppedFiles = nil
        return dropped.urls
    }

    func takeHandedAttachments(for ref: ConversationRef) -> [StagedAttachments.Outgoing] {
        guard let handed = handedAttachments, handed.conversation == ref else { return [] }
        handedAttachments = nil
        return handed.outgoing
    }

    /// A conversation that's gone (left, deleted) leaves every remembered selection, and every
    /// screen showing it goes back to before it.
    func forget(_ ref: ConversationRef) {
        selections = selections.filter { $0.value != ref }
        if selected == ref { selected = nil }
        if let index = path.firstIndex(where: { $0.conversation == ref }) { path = Array(path[..<index]) }
        clearPanels { $0 == ref }
    }

    /// Accounts that went: their conversations close wherever they show, and their places in the
    /// sidebar and the pages go.
    func forget(accounts: Set<AccountId>) {
        selections = selections.filter { !accounts.contains($0.value.accountId) }
        for item in selections.keys where item.accountID.map(accounts.contains) == true { selections[item] = nil }
        if let selected, accounts.contains(selected.accountId) { self.selected = nil }
        if let account = sidebar.accountID, accounts.contains(account) { sidebar = .all }
        if let index = path.firstIndex(where: { $0.conversation.map { accounts.contains($0.accountId) } ?? $0.isArchive(of: accounts) }) {
            path = Array(path[..<index])
        }
        if let page, accounts.contains(page) { self.page = nil }
        clearPanels { accounts.contains($0.accountId) }
        if let sheet, sheet.accountID.map(accounts.contains) == true { self.sheet = nil }
    }

    private func clearPanels(where gone: (ConversationRef) -> Bool) {
        if let thread, gone(thread.conversation) { self.thread = nil }
        if let threadsConversation, gone(threadsConversation) { self.threadsConversation = nil }
        if let mentionsConversation, gone(mentionsConversation) { self.mentionsConversation = nil }
        if let searchConversation, gone(searchConversation) { self.searchConversation = nil }
        if let detailsConversation, gone(detailsConversation) { self.detailsConversation = nil }
        if let droppedFiles, gone(droppedFiles.conversation) { self.droppedFiles = nil }
    }

    func reset() {
        path = []
        category = nil
        page = nil
        selections = [:]
        sidebar = .all
        isShowingArchive = false
        selected = nil
        thread = nil
        threadsConversation = nil
        mentionsConversation = nil
        searchConversation = nil
        detailsConversation = nil
        menuRequest = nil
        droppedFiles = nil
        sheet = nil
    }
}

extension Route {
    var conversation: ConversationRef? {
        switch self {
        case .conversation(let ref), .message(let ref, _), .info(let ref), .search(let ref): ref
        case .archived: nil
        }
    }

    func isArchive(of accounts: Set<AccountId>) -> Bool {
        if case .archived(let source) = self, let account = source.accountID { return accounts.contains(account) }
        return false
    }
}

extension Navigation.Sheet {
    /// The account a sheet acts for, when it names one.
    var accountID: AccountId? {
        switch self {
        case .newMessage(let id), .newGroup(let id), .browseRooms(let id): id
        case .addPeople(let ref), .encryptionDevices(let ref): ref.accountId
        case .signInAgain(let id): id
        case .settings, .addAccount, .createXMPPAccount: nil
        }
    }
}
