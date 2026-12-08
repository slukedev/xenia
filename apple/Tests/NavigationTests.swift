import Foundation
import XeniaCore
import Testing
@testable import Xenia

@Suite("Navigation")
struct NavigationTests {
    private let work = ConversationRef(accountId: "11111111-1111-1111-1111-111111111111", id: "!a:localhost")
    private let home = ConversationRef(accountId: "22222222-2222-2222-2222-222222222222", id: "!a:localhost")

    @Test("Opening from a notification or a link closes whatever covered the conversation")
    func openClearsCovers() {
        let navigation = Navigation()
        navigation.sheet = .settings
        navigation.thread = ThreadRef(conversation: work, root: "$root")
        navigation.threadsConversation = work
        navigation.detailsConversation = work

        navigation.open(home)

        #expect(navigation.sheet == nil)
        #expect(navigation.thread == nil)
        #expect(navigation.threadsConversation == nil)
        #expect(navigation.detailsConversation == nil)
        #expect(navigation.openConversation == home)
    }

    @Test("The same room in two accounts is two conversations")
    func sameRoomTwoAccounts() {
        let navigation = Navigation()
        navigation.open(work)
        #expect(navigation.openConversation == work)
        #expect(navigation.openConversation != home)
        navigation.droppedFiles = DroppedFiles(conversation: work, urls: [URL(filePath: "/tmp/a.png")])
        #expect(navigation.takeDroppedFiles(for: home).isEmpty)
    }

    @Test("Files dropped on a conversation's row go to that conversation, once")
    func droppedFilesHandOverOnce() {
        let navigation = Navigation()
        let file = URL(filePath: "/tmp/photo.jpeg")
        navigation.droppedFiles = DroppedFiles(conversation: work, urls: [file])

        #expect(navigation.takeDroppedFiles(for: home).isEmpty)
        #expect(navigation.takeDroppedFiles(for: work) == [file])
        #expect(navigation.takeDroppedFiles(for: work).isEmpty)
    }

    @Test("Opening at a message keeps which message")
    func openAtMessage() {
        let navigation = Navigation()
        navigation.open(work, eventID: "$found")
        #if os(macOS)
        #expect(navigation.focusedEventID == "$found")
        #else
        #expect(navigation.path == [.message(work, eventID: "$found")])
        #endif
    }

    @Test("Opening a conversation shows its account's page, and leaves a category it isn't in")
    func openMovesTheList() {
        let navigation = Navigation()
        navigation.categoryOfAccount = { $0 == work.accountId ? "work" : nil }
        navigation.category = "work"
        navigation.open(home)
        #expect(navigation.category == nil)
        #expect(navigation.page == home.accountId)

        navigation.category = "work"
        navigation.open(work)
        #expect(navigation.category == "work")
    }

    @Test("An account that goes takes its conversations, panels and remembered places with it")
    func forgettingAccounts() {
        let navigation = Navigation()
        navigation.open(work)
        navigation.searchConversation = work
        navigation.page = work.accountId
        navigation.sheet = .newMessage(work.accountId)

        navigation.forget(accounts: [work.accountId])

        #expect(navigation.openConversation == nil)
        #expect(navigation.searchConversation == nil)
        #expect(navigation.page == nil)
        #expect(navigation.sheet == nil)
    }

    @Test("A conversation left closes wherever it shows")
    func forgettingConversation() {
        let navigation = Navigation()
        navigation.open(work)
        navigation.thread = ThreadRef(conversation: work, root: "$root")
        navigation.forget(work)
        #expect(navigation.openConversation == nil)
        #expect(navigation.thread == nil)
    }

    @Test("Sidebar items and list sources survive scene storage", arguments: [
        SidebarItem.all, .category("c1"), .account("a1"), .accountKind("a1", .chats), .accountKind("a1", .rooms),
    ])
    func sidebarKeys(item: SidebarItem) {
        #expect(SidebarItem(key: item.key) == item)
        #expect(ListSource(key: item.source.key) == item.source)
    }

    @Test("A conversation's key names its account and its room, whatever the room's ID holds")
    func conversationKeys() {
        let odd = ConversationRef(accountId: work.accountId, id: "luke|ops@example.org")
        #expect(ConversationRef(key: odd.key) == odd)
        #expect(ConversationRef(key: "!room:localhost") == nil)
        #expect(ConversationRef(key: "|!room:localhost") == nil)
    }

    #if os(macOS)
    @Test("Each sidebar item keeps its own selection, and a room that's gone leaves them all")
    func selections() {
        let navigation = Navigation()
        navigation.selected = work
        navigation.sidebar = .account(home.accountId)
        navigation.selected = home

        navigation.sidebar = .all
        #expect(navigation.selected == work)

        navigation.forget(home)
        navigation.sidebar = .account(home.accountId)
        #expect(navigation.selected == nil)
    }

    @Test("Opening another account's conversation leaves an account's list for All Messages")
    func openLeavesOtherAccount() {
        let navigation = Navigation()
        navigation.sidebar = .accountKind(work.accountId, .chats)
        navigation.open(home)
        #expect(navigation.sidebar == .all)
        #expect(navigation.selected == home)

        navigation.sidebar = .accountKind(work.accountId, .chats)
        navigation.open(work, kind: .rooms)
        #expect(navigation.sidebar == .account(work.accountId))
    }
    #endif
}
