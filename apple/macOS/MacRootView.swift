import XeniaCore
import SwiftUI

/// The Mac window, as Mail lays out mailboxes: the lists in the sidebar (every account, each
/// category, each account and its chats and rooms), the conversations of the one chosen beside
/// it, and the open conversation on the right. With one account and no categories there's one
/// list, so the sidebar starts hidden and the window looks as it always has.
struct MacRootView: View {
    @Environment(AppModel.self) private var model
    @State private var columns = NavigationSplitViewVisibility.all
    @State private var previousItem = SidebarItem.all
    /// Where the window was, so relaunching returns to the same list and conversation.
    @SceneStorage("xenia.sidebar") private var savedSidebar = ""
    @SceneStorage("xenia.conversation") private var savedConversation = ""

    /// More than one list to choose from.
    private var hasSidebar: Bool {
        model.hasSeveralAccounts || !model.organize.categories.isEmpty
    }

    var body: some View {
        @Bindable var navigation = model.navigation
        NavigationSplitView(columnVisibility: $columns) {
            MacSidebar()
                .navigationSplitViewColumnWidth(min: 180, ideal: 220, max: 300)
        } content: {
            MacListColumn()
                .navigationSplitViewColumnWidth(min: 260, ideal: 320, max: 440)
        } detail: {
            if let ref = navigation.selected, model.conversation(ref) != nil, model.account(ref.accountId) != nil {
                MacConversationDetail(ref: ref)
                    .id(ref)
            } else if !model.listsLoaded && model.together.list.isEmpty {
                // Launching, or returning to a conversation while the lists load: wait quietly
                // rather than flash "No Conversation Selected".
                Color.clear
            } else {
                NoConversationSelected()
            }
        }
        .sheet(item: $navigation.sheet) { sheet in
            SheetContent(sheet: sheet)
        }
        .errorAlert("Something Went Wrong", message: Bindable(model).errorMessage)
        .verificationSheet(isHost: model.navigation.sheet == nil && model.verification?.fromSettings != true)
        .onChange(of: model.navigation.selected) { _, ref in
            let navigation = model.navigation
            navigation.thread = nil
            navigation.threadsConversation = nil
            navigation.detailsConversation = nil
            if navigation.searchConversation != ref { navigation.searchConversation = nil }
            model.pushNotificationContext()
            savedConversation = ref?.key ?? ""
        }
        .onChange(of: model.navigation.sidebar) { _, item in
            savedSidebar = item.key
            // An account's Chats or Rooms is the filter's kind too; leaving one clears it.
            if case .accountKind(_, let kind) = item {
                model.setQuery(kind: .some(kind))
            } else if case .accountKind = previousItem {
                model.setQuery(kind: .some(nil))
            }
            previousItem = item
        }
        // Search All Conversations brings back a hidden column; the list takes the request.
        .onChange(of: model.navigation.menuRequest) { _, request in
            if request == .findInSidebar, columns == .detailOnly { columns = .doubleColumn }
        }
        .onChange(of: hasSidebar, initial: true) { _, has in
            // A second account or a first category brings the sidebar out; back to one list, it goes.
            if has, columns == .doubleColumn { columns = .all }
            if !has, columns == .all { columns = .doubleColumn }
        }
        .onAppear {
            guard model.navigation.selected == nil else { return }
            if let item = SidebarItem(key: savedSidebar), MacSidebarItems.exists(item, model: model) {
                model.navigation.sidebar = item
            }
            if let ref = ConversationRef(key: savedConversation), model.account(ref.accountId) != nil {
                model.navigation.selected = ref
            }
        }
        // Messages' toolbar carries no window title: the person in the middle says where you are.
        .toolbar(removing: .title)
        .searchEverythingPalette()
        .frame(minWidth: 760, minHeight: 480)
    }
}

/// The sidebar's lists, in the order ⌘1 to ⌘9 reach them.
enum MacSidebarItems {
    static func all(_ model: AppModel) -> [SidebarItem] {
        [.all] + model.organize.categories.map { .category($0.id) } + (model.hasSeveralAccounts ? model.accounts.map { .account($0.id) } : [])
    }

    static func exists(_ item: SidebarItem, model: AppModel) -> Bool {
        switch item {
        case .all: true
        case .category(let id): model.category(id) != nil
        case .account(let id), .accountKind(let id, _): model.account(id) != nil
        }
    }

    static func title(_ item: SidebarItem, model: AppModel) -> String {
        switch item {
        case .all: AccountsCopy.allMessages
        case .category(let id): model.category(id)?.name ?? AccountsCopy.category
        case .account(let id): model.account(id)?.displayTitle ?? AccountsCopy.account
        case .accountKind(_, let kind): AccountsCopy.kindName(kind)
        }
    }
}

private struct NoConversationSelected: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        let account = model.navigation.sidebar.accountID
        ContentUnavailableView {
            Label("No Conversation Selected", systemImage: "bubble.left.and.bubble.right")
        } actions: {
            if !model.accounts(where: \.directChats).isEmpty {
                Button("New Message") { model.navigation.sheet = .newMessage(account) }
            }
        }
    }
}

/// The sidebar: All Messages, the categories, then each account with its chats and rooms.
private struct MacSidebar: View {
    @Environment(AppModel.self) private var model
    @SceneStorage("xenia.expandedAccounts") private var expandedKeys = ""

    var body: some View {
        let navigation = model.navigation
        List(selection: Binding(get: { navigation.sidebar }, set: { if let item = $0 { navigation.sidebar = item } })) {
            Section {
                row(.all, title: AccountsCopy.allMessages, symbol: "tray.2", tint: .accentColor, unread: model.together.list.unread.total)
                ForEach(model.organize.categories) { category in
                    row(.category(category.id), title: category.name, symbol: category.symbolName, tint: category.tint,
                        unread: model.categoryLists[category.id]?.list.unread.total ?? 0)
                }
            }
            if model.hasSeveralAccounts {
                Section(AccountsCopy.accounts) {
                    ForEach(model.accounts, id: \.id) { account in
                        let counts = model.accountLists[account.id]?.list.unread
                        DisclosureGroup(isExpanded: expanded(account.id)) {
                            row(.accountKind(account.id, .chats), title: AccountsCopy.chats,
                                symbol: FilterMenu.symbol(.chats), tint: .secondary, unread: counts?.chats ?? 0)
                            row(.accountKind(account.id, .rooms), title: AccountsCopy.rooms,
                                symbol: FilterMenu.symbol(.rooms), tint: .secondary, unread: counts?.rooms ?? 0)
                        } label: {
                            accountRow(account, unread: counts?.total ?? 0)
                        }
                    }
                }
            }
        }
        .listStyle(.sidebar)
        .toolbar(removing: .sidebarToggle)
    }

    private func row(_ item: SidebarItem, title: String, symbol: String, tint: Color, unread: UInt32) -> some View {
        Label {
            Text(title).lineLimit(1)
        } icon: {
            Image(systemName: symbol).foregroundStyle(tint)
        }
        .badge(Int(unread))
        .tag(item)
    }

    private func accountRow(_ account: AccountInfo, unread: UInt32) -> some View {
        Label {
            HStack(spacing: Theme.Spacing.xs) {
                Text(account.displayTitle).lineLimit(1)
                if account.needsSignIn {
                    Image(systemName: "exclamationmark.circle.fill")
                        .foregroundStyle(.orange)
                        .help(AccountsCopy.signedOutTitle(account.displayTitle))
                        .accessibilityLabel(Text(AccountsCopy.signedOutTitle(nil)))
                }
            }
        } icon: {
            Image(systemName: account.symbolName).foregroundStyle(account.tint)
        }
        .badge(Int(unread))
        .tag(SidebarItem.account(account.id))
        .contextMenu {
            Button(AccountsCopy.markAllRead) { RoomActions(model: model).markAllRead([account.id], kind: nil) }
            if account.needsSignIn {
                Button(AccountsCopy.signInAgain) { model.navigation.sheet = .signInAgain(account.id) }
            }
        }
    }

    /// Accounts start folded; each remembers being opened, per window.
    private func expanded(_ id: AccountId) -> Binding<Bool> {
        Binding(
            get: { expandedKeys.split(separator: ",").contains { $0 == id } },
            set: { open in
                var keys = Set(expandedKeys.split(separator: ",").map(String.init))
                if open { keys.insert(id) } else { keys.remove(id) }
                expandedKeys = keys.sorted().joined(separator: ",")
            }
        )
    }
}

/// The middle column: the chosen list's name, a find field that also searches people and
/// messages, the filter in effect, and the conversations.
private struct MacListColumn: View {
    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var search = SearchModel()
    @FocusState private var searchFocused: Bool

    var body: some View {
        let navigation = model.navigation
        let item = navigation.sidebar
        VStack(spacing: 0) {
            if let notice = model.connectionNotice(for: item.source) {
                ConnectionNotice(
                    text: AccountsCopy.connection(notice.state, account: notice.account?.displayTitle) ?? "",
                    isConnecting: notice.state == .connecting
                )
                .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
            }
            FilterChips()
                .padding(.horizontal, Theme.Spacing.m)
                .padding(.bottom, model.query.isPlain ? 0 : Theme.Spacing.s)
            Group {
                if search.trimmed.isEmpty {
                    ConversationListView(source: item.source, isArchive: navigation.isShowingArchive)
                } else {
                    SearchResultsList(search: search) { ref, eventID in open(ref, eventID) }
                }
            }
            .scrollEdgeEffectStyle(.soft, for: .top)
        }
        .navigationTitle(MacSidebarItems.title(item, model: model))
        .searchable(text: Bindable(search).query, placement: .sidebar, prompt: "Search")
        .searchFocused($searchFocused)
        // Return opens the top conversation, as Mail's search opens the first match.
        .onSubmit(of: .search) {
            if let first = search.conversations.first { open(first.ref, nil) }
        }
        .task(id: search.query) { await search.run(model: model) }
        .onChange(of: model.navigation.menuRequest, initial: true) { _, request in
            guard request == .findInSidebar else { return }
            model.navigation.menuRequest = nil
            // After the column comes back, if it was hidden.
            Task { searchFocused = true }
        }
        .animation(Theme.Motion.panel, value: model.connectionNotices)
        .animation(Theme.Motion.row, value: model.query)
        .toolbar {
            ToolbarSpacer(.flexible)
            ToolbarItem {
                FilterMenu(source: item.source)
                    .menuIndicator(.hidden)
                    .help("Filter")
            }
            ToolbarItem {
                ComposeMenu(account: item.accountID)
                    .help("New Message (⌘N)")
            }
        }
    }

    private func open(_ ref: ConversationRef, _ eventID: String?) {
        model.navigation.open(ref, eventID: eventID)
        search.query = ""
        searchFocused = false
    }
}

/// Under the search field while a connection isn't normal: what's happening, quietly. (The
/// window's title is the conversation's, so this can't be its subtitle.)
private struct ConnectionNotice: View {
    let text: String
    let isConnecting: Bool

    var body: some View {
        HStack(spacing: 6) {
            if isConnecting {
                ProgressView().controlSize(.mini)
            } else {
                Image(systemName: "wifi.exclamationmark")
                    .font(.caption)
            }
            Text(text)
                .font(.caption)
                .lineLimit(2)
        }
        .foregroundStyle(.secondary)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, Theme.Spacing.l)
        .padding(.bottom, Theme.Spacing.s)
        .accessibilityElement(children: .combine)
    }
}

/// A conversation in the detail column: a thread opens over it, Threads and Details in popovers.
/// As in Messages, the person or room sits in the middle of the toolbar; clicking it shows
/// Details.
private struct MacConversationDetail: View {
    let ref: ConversationRef

    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var leaving: ConversationSummary?
    @State private var viewer = MediaViewerState()
    @State private var searchBeside = true
    @State private var searchState = ConversationSearchState()

    private nonisolated static let searchWidth: CGFloat = 340

    var body: some View {
        let navigation = model.navigation
        let room = model.conversation(ref)
        let focus: TimelineFocus = navigation.focusedEventID.map { .event(eventId: $0) } ?? .live
        ConversationView(ref: ref, focus: focus) { root in
            navigation.openThread(ref, root: root)
        }
        .id(focus)
        .threadPresentation(ref)
        // Beside the conversation, as threads open: a result scrolls the timeline to it and
        // the results stay for the next. Over it in a narrow window; a thread opened here takes
        // the place.
        .safeAreaInset(edge: .trailing, spacing: 0) {
            if searchBeside { searchPanel }
        }
        .overlay(alignment: .trailing) {
            if !searchBeside { searchPanel }
        }
        .animation(Theme.Motion.panel, value: navigation.searchConversation)
        .onGeometryChange(for: Bool.self) { $0.size.width >= Self.searchWidth + 560 } action: { searchBeside = $0 }
        .overlay { MediaViewer(state: viewer) }
        .environment(\.mediaViewer, viewer)
        .environment(\.accountID, ref.accountId)
        .onChange(of: ref) { viewer.closeNow() }
        // The window keeps the name (the Window menu lists it); the toolbar shows the person.
        .navigationTitle(room?.name ?? "")
        .toolbar {
            if viewer.isOpen {
                MediaViewerToolbar(state: viewer)
            } else {
                conversationToolbar(room: room)
            }
        }
        .onChange(of: navigation.menuRequest) { _, request in
            guard request == .leave else { return }
            navigation.menuRequest = nil
            leaving = model.conversation(ref)
        }
        .leaveConfirmation($leaving)
        .continuesOnOtherDevices(room)
        .onDisappear {
            if navigation.focusedEventID != nil { navigation.focusedEventID = nil }
        }
    }

    @ViewBuilder
    private var searchPanel: some View {
        let navigation = model.navigation
        if navigation.searchConversation == ref, navigation.thread?.conversation != ref {
            ConversationSearchView(ref: ref, state: searchState) { eventID in
                // The same result again scrolls back to it.
                if navigation.focusedEventID == eventID {
                    navigation.focusedEventID = nil
                    Task { navigation.focusedEventID = eventID }
                } else {
                    navigation.focusedEventID = eventID
                }
            } close: {
                navigation.searchConversation = nil
            }
            .frame(width: Self.searchWidth)
            .background(.background)
            .clipShape(.rect(cornerRadius: 14, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .strokeBorder(.separator, lineWidth: 1)
            }
            .shadow(color: .black.opacity(0.08), radius: 10, y: 2)
            .padding([.vertical, .trailing], Theme.Spacing.s)
            .transition(reduceMotion ? .opacity : .move(edge: .trailing).combined(with: .opacity))
        }
    }

    @ToolbarContentBuilder
    private func conversationToolbar(room: ConversationSummary?) -> some ToolbarContent {
        let navigation = model.navigation
        let can = model.account(ref.accountId)?.capabilities
        ToolbarItem(placement: .principal) {
            ConversationTitle(ref: ref, room: room, encryption: model.encryptionState(ref)) { toggleDetails() }
                .popover(isPresented: showingDetails, arrowEdge: .bottom) {
                    ConversationInfoView(ref: ref) {
                        navigation.detailsConversation = nil
                        navigation.threadsConversation = ref
                    } openSearch: {
                        navigation.detailsConversation = nil
                        navigation.searchConversation = ref
                    }
                    .frame(width: 340, height: 480)
                }
        }
        // The photo and pill are the title; no glass capsule around them.
        .sharedBackgroundVisibility(.hidden)
        if room?.isInvite != true, can?.threads == true {
            ToolbarItem(placement: .primaryAction) {
                Button("Threads", systemImage: "bubble.left.and.text.bubble.right") {
                    navigation.mentionsConversation = nil
                    navigation.threadsConversation = navigation.threadsConversation == nil ? ref : nil
                }
                .help("Show All Threads (⇧⌘T)")
                .popover(isPresented: Binding(
                    get: { navigation.threadsConversation == ref },
                    set: { if !$0 { navigation.threadsConversation = nil } }
                ), arrowEdge: .bottom) {
                    ThreadListView(ref: ref) { root in
                        navigation.threadsConversation = nil
                        navigation.openThread(ref, root: root)
                    }
                    .frame(width: 380, height: 460)
                }
            }
        }
        // In a chat with one person, every message is to you: nothing to list.
        if room?.isInvite != true, room?.isDm != true, can?.mentionsList == true {
            // Each its own circle, with room between, as Messages spaces its buttons.
            ToolbarSpacer(.fixed, placement: .primaryAction)
            ToolbarItem(placement: .primaryAction) {
                Button {
                    navigation.threadsConversation = nil
                    navigation.mentionsConversation = navigation.mentionsConversation == nil ? ref : nil
                } label: {
                    MentionsButtonLabel(unread: room?.mentionCount ?? 0)
                }
                .help("Show Mentions (⇧⌘M)")
                .popover(isPresented: Binding(
                    get: { navigation.mentionsConversation == ref },
                    set: { if !$0 { navigation.mentionsConversation = nil } }
                ), arrowEdge: .bottom) {
                    MentionListView(ref: ref) { destination in
                        navigation.mentionsConversation = nil
                        switch destination {
                        case .message(let eventID):
                            navigation.open(ref, eventID: eventID)
                        case .thread(let root):
                            navigation.openThread(ref, root: root)
                        }
                    }
                    .frame(width: 380, height: 460)
                }
            }
        }
    }

    private var showingDetails: Binding<Bool> {
        let navigation = model.navigation
        return Binding(
            get: { navigation.detailsConversation == ref },
            set: { if !$0 { navigation.detailsConversation = nil } }
        )
    }

    private func toggleDetails() {
        let navigation = model.navigation
        navigation.detailsConversation = navigation.detailsConversation == ref ? nil : ref
    }
}

/// The person or room in the middle of the toolbar, as in Messages: their photo, and their name
/// on a small glass pill tucked under it, which reads over messages scrolling beneath. The photo
/// and name open Details; the lock on the pill, closed or open, opens the encryption popover.
private struct ConversationTitle: View {
    let ref: ConversationRef
    let room: ConversationSummary?
    let encryption: EncryptionState?
    let action: () -> Void

    @Environment(AppModel.self) private var model
    @State private var hovering = false
    @State private var showingEncryption = false

    var body: some View {
        // The photo fills the bar; the pill hangs below it, over the conversation.
        ZStack(alignment: .bottom) {
            Button(action: action) {
                avatar
                    .padding(.top, 2)
                    .padding(.bottom, 15)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityHidden(true)
            namePill
                .fixedSize()
        }
        // The toolbar centers the taller frame; this keeps the photo in line with the window buttons.
        .offset(y: 7)
        .onHover { over in withAnimation(Theme.Motion.hover) { hovering = over } }
    }

    @ViewBuilder
    private var avatar: some View {
        if let room {
            ConversationAvatar(room: room, size: 34)
                .environment(\.showsAccountBadges, model.hasSeveralAccounts)
        } else {
            Color.clear.frame(width: 34, height: 34)
        }
    }

    /// The chevron points down: the details open below, in a popover.
    private var namePill: some View {
        let lock = EncryptionLock(encryption)
        return HStack(spacing: 0) {
            if let lock {
                Button {
                    model.navigation.detailsConversation = nil
                    showingEncryption.toggle()
                } label: {
                    Image(systemName: lock.symbol)
                        .font(.system(size: 8, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .padding(.leading, 8)
                        .padding(.trailing, 3)
                        .padding(.vertical, 2.5)
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .help(lock.label)
                .accessibilityLabel(Text(lock.label))
                .accessibilityHint(Text(EncryptionCopy.title))
                .popover(isPresented: $showingEncryption, arrowEdge: .bottom) {
                    EncryptionSummary(ref: ref) {
                        model.navigation.sheet = .encryptionDevices(ref)
                    }
                }
            }
            Button(action: action) {
                HStack(spacing: 3) {
                    Text(room?.name ?? "")
                        .font(.system(size: 11, weight: .semibold))
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Image(systemName: "chevron.down")
                        .font(.system(size: 7, weight: .bold))
                        .foregroundStyle(.secondary)
                        .opacity(hovering ? 1 : 0.6)
                }
                .padding(.leading, lock == nil ? 8 : 0)
                .padding(.trailing, 8)
                .padding(.vertical, 2.5)
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .help("Show Details (⌘I)")
            .accessibilityLabel(Text("\(room?.name ?? ""), Details"))
        }
        .frame(maxWidth: 280)
        .glassEffect(.regular, in: .capsule)
    }
}
