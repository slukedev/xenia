import AppKit
import XeniaCore
import SwiftUI

/// The menu bar: every action has a home here, with the standard shortcuts. Conversation
/// commands act on the conversation the window shows (Navigation is shared by every window), so
/// they work wherever the keyboard focus is.
struct XeniaCommands: Commands {
    let model: AppModel

    private var ready: Bool { model.phase == .ready }

    /// The conversation on screen, unless a sheet covers it.
    private var room: ConversationSummary? {
        let navigation = model.navigation
        guard ready, navigation.sheet == nil, let ref = navigation.selected else { return nil }
        return model.conversation(ref)
    }

    /// A joined conversation is in front: invitations have nothing to mark, mute or search.
    private var joined: ConversationSummary? {
        guard let room, !room.isInvite else { return nil }
        return room
    }

    /// Its timeline is in view: not hidden by a thread opened over it.
    private var timeline: ConversationSummary? {
        let navigation = model.navigation
        guard navigation.thread == nil || !navigation.threadCoversConversation else { return nil }
        return joined
    }

    private var can: AccountCapabilities? {
        joined.flatMap { model.account($0.accountId)?.capabilities }
    }

    var body: some Commands {
        CommandGroup(replacing: .newItem) {
            Button("New Message") { open(.newMessage(model.navigation.sidebar.accountID)) }
                .keyboardShortcut("n")
                .disabled(!ready || model.accounts(where: \.directChats).isEmpty)
            Button("New Group") { open(.newGroup(model.navigation.sidebar.accountID)) }
                .keyboardShortcut("n", modifiers: [.command, .shift])
                .disabled(!ready || model.accounts(where: \.groups).isEmpty)
            Button("Browse Rooms…") { open(.browseRooms(model.navigation.sidebar.accountID)) }
                .keyboardShortcut("b", modifiers: [.command, .shift])
                .disabled(!ready || model.accounts(where: \.publicDirectory).isEmpty)
            Divider()
            Button(AccountsCopy.addAccount + "…") { open(.addAccount) }
        }
        TextEditingCommands()
        // As in Mail: ⌘F searches what's open, ⌥⌘F the whole list. Placed ahead of the text
        // system's Find, these take the keys and its items go without them. (Declared before
        // TextEditingCommands, they'd be dropped.)
        CommandGroup(before: .textEditing) {
            Button("Search in Conversation…") {
                guard let joined else { return }
                model.showMainWindow()
                let navigation = model.navigation
                // A thread open here has the panel's place.
                if navigation.thread?.conversation == joined.ref { navigation.thread = nil }
                if navigation.searchConversation == joined.ref {
                    navigation.menuRequest = .findInConversation
                } else {
                    navigation.searchConversation = joined.ref
                }
            }
            .keyboardShortcut("f")
            .disabled(joined == nil || can?.messageSearch != true)
            Button("Search All Conversations") {
                guard ready else { return }
                model.showMainWindow()
                model.navigation.menuRequest = .findInSidebar
            }
            .keyboardShortcut("f", modifiers: [.command, .option])
            .disabled(!ready)
            // The window's palette takes it; pressed again, it closes.
            Button("Search Everything…") {
                model.showMainWindow()
                model.navigation.everythingQuery = ""
            }
            .keyboardShortcut("k")
            .disabled(!ready || model.navigation.sheet != nil)
            Divider()
        }
        CommandMenu("Conversation") {
            conversationItems
        }
        // Xenia keeps running with its windows closed, so notifications arrive. As in Messages,
        // Window > Xenia brings the main window back.
        CommandGroup(before: .windowList) {
            Button("Xenia") { model.showMainWindow() }
                .keyboardShortcut("0")
            Divider()
        }
        // Xenia has no help book; the menu shouldn't promise one.
        CommandGroup(replacing: .help) {}
        // View > Show Sidebar (⌃⌘S), as SidebarCommands has it, but By Account has no sidebar to show.
        CommandGroup(replacing: .sidebar) {
            if !model.pagesAccounts {
                Button(model.navigation.sidebarShown ? OrganizeCopy.hideSidebar : OrganizeCopy.showSidebar) {
                    NSApp.sendAction(#selector(NSSplitViewController.toggleSidebar(_:)), to: nil, from: nil)
                }
                .keyboardShortcut("s", modifiers: [.command, .control])
            }
        }
        // ⌘1 to ⌘9 go to the sidebar's lists in order, as in Mail; By Account, to the pages.
        CommandGroup(after: .sidebar) {
            if model.pagesAccounts {
                AccountPageCommands(model: model)
            } else {
                let items = Array(MacSidebarItems.all(model).prefix(9))
                ForEach(Array(items.enumerated()), id: \.element.key) { index, item in
                    Button(MacSidebarItems.title(item, model: model)) {
                        model.showMainWindow()
                        model.navigation.sidebar = item
                    }
                    .keyboardShortcut(KeyEquivalent(Character(String(index + 1))))
                    .disabled(!ready)
                }
                if !items.isEmpty { Divider() }
            }
        }
    }

    @ViewBuilder
    private var conversationItems: some View {
        let actions = RoomActions(model: model)
        let shown = joined.map { model.shown($0) }
        Button(shown?.isUnread == true ? "Mark as Read" : "Mark as Unread") {
            if let joined { actions.toggleRead(joined) }
        }
        .keyboardShortcut("u", modifiers: [.command, .shift])
        .disabled(joined == nil || (shown?.isUnread != true && can?.markedUnread != true))
        Button(shown?.isPinned == true ? "Unpin" : "Pin") {
            if let joined { actions.togglePinned(joined) }
        }
        .disabled(joined == nil || joined?.isArchived == true || can?.pins != true)
        Button(joined?.isArchived == true ? "Unarchive" : "Archive") {
            if let joined { actions.toggleArchived(joined) }
        }
        .disabled(joined == nil || can?.archive != true)
        Button(shown?.isMuted == true ? "Unmute" : "Mute") {
            if let joined { actions.toggleMute(joined) }
        }
        .disabled(joined == nil || can?.notificationModes != true)
        Divider()
        Button("Tapback…") { request(.tapback) }
            .keyboardShortcut("t")
            .disabled(timeline == nil || can?.reactions != true)
        Button("Show All Threads") {
            guard let joined else { return }
            let navigation = model.navigation
            navigation.mentionsConversation = nil
            navigation.threadsConversation = navigation.threadsConversation == nil ? joined.ref : nil
        }
        .keyboardShortcut("t", modifiers: [.command, .shift])
        .disabled(joined == nil || can?.threads != true)
        Button("Show Mentions") {
            guard let joined else { return }
            let navigation = model.navigation
            navigation.threadsConversation = nil
            navigation.mentionsConversation = navigation.mentionsConversation == nil ? joined.ref : nil
        }
        .keyboardShortcut("m", modifiers: [.command, .shift])
        .disabled(joined?.hasMentionsList != true || can?.mentionsList != true)
        Button("Jump to Latest") { request(.jumpToLatest) }
            // ⌘↓ belongs to the message field (end of the text).
            .keyboardShortcut(.downArrow, modifiers: [.command, .option])
            .disabled(timeline == nil)
        Button("Show Details") {
            guard let room else { return }
            let navigation = model.navigation
            navigation.detailsConversation = navigation.detailsConversation == nil ? room.ref : nil
        }
        .keyboardShortcut("i")
        .disabled(room == nil)
        Divider()
        Button("Next Conversation") { step(by: 1) }
            .keyboardShortcut(.tab, modifiers: .control)
            .disabled(!ready)
        Button("Previous Conversation") { step(by: -1) }
            .keyboardShortcut(.tab, modifiers: [.control, .shift])
            .disabled(!ready)
        Divider()
        let sidebar = model.navigation.sidebar
        Button("Mark All as Read") {
            actions.markAllRead(model.accounts(in: sidebar.source).map(\.id), kind: sidebar.kind ?? model.query.kind)
        }
        .keyboardShortcut("k", modifiers: [.command, .shift])
        // Only when there's something it would mark, as the list counts it.
        .disabled(!ready || model.list(sidebar.source).list.unread.total == 0)
        Divider()
        Button(joined?.isDm == true ? "Delete Chat…" : "Leave Room…") { request(.leave) }
            .disabled(joined == nil)
    }

    /// Moves through the list as Messages' Control-Tab does, wrapping at the ends.
    private func step(by offset: Int) {
        let navigation = model.navigation
        guard let next = model.neighbor(of: navigation.selected, by: offset, in: navigation.sidebar.source) else { return }
        navigation.selected = next
    }

    private func request(_ request: MenuRequest) {
        model.navigation.menuRequest = request
    }

    /// Sheets need a window to open over: one opens if they're all closed.
    private func open(_ sheet: Navigation.Sheet) {
        model.showMainWindow()
        model.navigation.sheet = sheet
    }
}
