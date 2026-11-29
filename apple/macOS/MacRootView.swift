import XeniaCore
import SwiftUI

/// The Mac window, as Mail lays out mailboxes: the lists in the sidebar (every account, each
/// category, each account and its chats and rooms), the conversations of the one chosen beside
/// it, and the open conversation on the right. The sidebar shows until the person hides it.
struct MacRootView: View {
    @Environment(AppModel.self) private var model
    @State private var columns = NavigationSplitViewVisibility.all
    @State private var previousItem = SidebarItem.all
    /// Where the window was, so relaunching returns to the same list and conversation.
    @SceneStorage("xenia.sidebar") private var savedSidebar = ""
    @SceneStorage("xenia.conversation") private var savedConversation = ""
    /// Whether the person hid the sidebar in this window. Only read from a window wide enough
    /// that the system wouldn't have folded it by itself.
    @SceneStorage("xenia.sidebarHidden") private var sidebarHidden = false
    @State private var width: CGFloat = 0

    var body: some View {
        @Bindable var navigation = model.navigation
        NavigationSplitView(columnVisibility: $columns) {
            MacSidebar()
                .hidesSidebarToggleForPages()
                .navigationSplitViewColumnWidth(min: 190, ideal: 240, max: 320)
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
        .onChange(of: columns, initial: true) { _, columns in
            model.navigation.sidebarShown = columns == .all
            guard width >= Self.roomForSidebar, !model.pagesAccounts else { return }
            sidebarHidden = columns != .all
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { new in
            // Narrowed, the system folds the sidebar; widened again, it comes back unless hidden.
            if width < Self.roomForSidebar, new >= Self.roomForSidebar, !sidebarHidden, !model.pagesAccounts, columns == .doubleColumn {
                columns = .all
            }
            width = new
        }
        .onAppear {
            if sidebarHidden { columns = .doubleColumn }
            guard model.navigation.selected == nil else { return }
            if let item = SidebarItem(key: savedSidebar), MacSidebarItems.exists(item, model: model) {
                model.navigation.sidebar = item
            }
            if let ref = ConversationRef(key: savedConversation), model.account(ref.accountId) != nil {
                model.navigation.selected = ref
            }
        }
        // The list names itself beside the sidebar button (below); the window's own title would
        // push the list's buttons out of its column.
        .toolbar(removing: .title)
        .accountPages(columns: $columns)
        .searchEverythingPalette()
        .frame(minWidth: 760, minHeight: 480)
    }

    private static let roomForSidebar: CGFloat = 980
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

/// The middle column: the chosen list's name, a find field that also searches people and
/// messages, the filter in effect, and the conversations.
private struct MacListColumn: View {
    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var search = SearchModel()
    @FocusState private var searchFocused: Bool
    @State private var searchPick: SearchPick?
    @FocusState private var resultsFocused: Bool
    /// The column's width and its buttons', so they sit at the column's trailing edge: a
    /// flexible toolbar space here runs on into the conversation's part of the toolbar.
    @State private var columnWidth: CGFloat = 0
    @State private var filterWidth: CGFloat = 0
    @State private var composeWidth: CGFloat = 0
    private var buttonsWidth: CGFloat { filterWidth + composeWidth }
    /// The toolbar's gaps between the three items and its inset from the column's edges, and the
    /// window's buttons when this column is the first (By Account has no sidebar).
    private var toolbarMargins: CGFloat { Self.toolbarMargins + (model.pagesAccounts ? Self.windowButtons : 0) }
    private static let toolbarMargins: CGFloat = 28
    private static let windowButtons: CGFloat = 90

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
            FilterChips(isKindPage: item.isKindPage)
                .padding(.horizontal, Theme.Spacing.m)
                .padding(.bottom, model.query.filter == .all && (item.isKindPage || model.query.kind == nil) ? 0 : Theme.Spacing.s)
            Group {
                if search.trimmed.isEmpty {
                    MacListContent(source: item.source, isArchive: navigation.isShowingArchive)
                } else {
                    SearchResultsList(search: search, selection: $searchPick) { ref, eventID in open(ref, eventID) }
                        .focused($resultsFocused)
                        .onExitCommand(perform: endSearch)
                }
            }
            .scrollEdgeEffectStyle(.soft, for: .top)
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { columnWidth = $0 }
        .navigationTitle(MacSidebarItems.title(item, model: model))
        .navigationSubtitle(MacSidebarItems.subtitle(item, model: model))
        .searchable(text: Bindable(search).query, placement: .sidebar, prompt: "Search")
        .searchFocused($searchFocused)
        // Return opens the best match, as Mail's search opens the first message.
        .onSubmit(of: .search) {
            if let first = searchPick ?? SearchPick.first(in: search) { searchPick = first }
        }
        // Down from the field walks the results, as in Mail.
        .onKeyPress(.downArrow) {
            guard searchFocused, !search.trimmed.isEmpty, let first = SearchPick.first(in: search) else { return .ignored }
            if searchPick == nil { searchPick = first }
            resultsFocused = true
            return .handled
        }
        .task(id: search.query) { await search.run(model: model) }
        .onChange(of: search.query) { searchPick = nil }
        .onChange(of: model.navigation.menuRequest, initial: true) { _, request in
            guard request == .findInSidebar else { return }
            model.navigation.menuRequest = nil
            // After the column comes back, if it was hidden.
            Task { searchFocused = true }
        }
        .animation(Theme.Motion.panel, value: model.connectionNotices)
        .animation(Theme.Motion.row, value: model.query)
        .toolbar {
            ToolbarItem(placement: .navigation) {
                ListTitle(title: MacSidebarItems.title(item, model: model), subtitle: MacSidebarItems.subtitle(item, model: model))
                    // Takes the column's width less the buttons', so they sit at its trailing edge
                    // and a long name ends in "…" rather than pushing them out of the column.
                    .frame(width: columnWidth > 0 ? max(0, columnWidth - buttonsWidth - toolbarMargins) : nil, alignment: .leading)
            }
            .sharedBackgroundVisibility(.hidden)
            ToolbarItem {
                FilterMenu(source: item.source, isKindPage: item.isKindPage)
                    .menuIndicator(.hidden)
                    .help("Filter")
                    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { filterWidth = $0 }
            }
            ToolbarItem {
                ComposeMenu(account: item.accountID)
                    .help("New Message (⌘N)")
                    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { composeWidth = $0 }
            }
        }
    }

    /// The results stay, as Mail's and Messages' do, so the next one is a click or arrow away.
    private func open(_ ref: ConversationRef, _ eventID: String?) {
        model.navigation.open(ref, eventID: eventID)
    }

    private func endSearch() {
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
        let showsThreads = room?.isInvite != true && can?.threads == true
        let showsMentions = room?.hasMentionsList == true && can?.mentionsList == true
        let threadsButton = showsThreads && room?.hasThreads == true && model.preferences.showsThreadsButton
        let mentionsButton = showsMentions && model.preferences.showsMentionsButton
        ToolbarItem(placement: .principal) {
            ConversationTitle(ref: ref, room: room, encryption: model.encryptionState(ref)) { toggleDetails() }
                .popover(isPresented: showingDetails, arrowEdge: .bottom) {
                    ConversationInfoView(ref: ref) {
                        navigation.detailsConversation = nil
                        navigation.threadsConversation = ref
                    } openSearch: {
                        navigation.detailsConversation = nil
                        navigation.searchConversation = ref
                    } openMentions: {
                        navigation.detailsConversation = nil
                        navigation.mentionsConversation = ref
                    }
                    .frame(width: 340, height: 480)
                }
                // With their buttons turned off, threads and mentions open from the name.
                .background {
                    if showsThreads, !threadsButton {
                        Color.clear.popover(isPresented: showingThreads, arrowEdge: .bottom) { threadList }
                    }
                }
                .overlay {
                    if showsMentions, !mentionsButton {
                        Color.clear
                            .allowsHitTesting(false)
                            .popover(isPresented: showingMentions, arrowEdge: .bottom) { mentionList }
                    }
                }
        }
        // The photo and pill are the title; no glass capsule around them.
        .sharedBackgroundVisibility(.hidden)
        if threadsButton {
            ToolbarItem(placement: .primaryAction) {
                Button("Threads", systemImage: "bubble.left.and.text.bubble.right") {
                    navigation.mentionsConversation = nil
                    navigation.threadsConversation = navigation.threadsConversation == nil ? ref : nil
                }
                .help("Show All Threads (⇧⌘T)")
                .popover(isPresented: showingThreads, arrowEdge: .bottom) { threadList }
            }
        }
        if mentionsButton {
            // Beside Threads with no spacer, the two share one glass capsule, as on iPhone.
            ToolbarItem(placement: .primaryAction) {
                Button {
                    navigation.threadsConversation = nil
                    navigation.mentionsConversation = navigation.mentionsConversation == nil ? ref : nil
                } label: {
                    MentionsButtonLabel(unread: room?.mentionCount ?? 0)
                }
                .help("Show Mentions (⇧⌘M)")
                .popover(isPresented: showingMentions, arrowEdge: .bottom) { mentionList }
            }
        }
    }

    private var threadList: some View {
        let navigation = model.navigation
        return ThreadListView(ref: ref) { root in
            navigation.threadsConversation = nil
            navigation.openThread(ref, root: root)
        }
        .frame(width: 380, height: 460)
    }

    private var mentionList: some View {
        let navigation = model.navigation
        return MentionListView(ref: ref) { destination in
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

    private var showingThreads: Binding<Bool> {
        let navigation = model.navigation
        return Binding(
            get: { navigation.threadsConversation == ref },
            set: { if !$0 { navigation.threadsConversation = nil } }
        )
    }

    private var showingMentions: Binding<Bool> {
        let navigation = model.navigation
        return Binding(
            get: { navigation.mentionsConversation == ref },
            set: { if !$0 { navigation.mentionsConversation = nil } }
        )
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

    /// The photo over the name, both inside the toolbar's 36-point band beside the buttons and
    /// search field: anything taller is clipped by the toolbar or covers the first message.
    private static let avatarSize: CGFloat = 23
    private static let pillHeight: CGFloat = 16
    private static let overlap: CGFloat = 3

    var body: some View {
        // The pill first and the photo over it, so the photo's account badge covers the pill.
        ZStack(alignment: .top) {
            namePill
                .fixedSize()
                .padding(.top, Self.avatarSize - Self.overlap)
            Button(action: action) {
                avatar.contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityHidden(true)
        }
        .frame(height: Self.avatarSize + Self.pillHeight - Self.overlap)
        .onHover { over in withAnimation(Theme.Motion.hover) { hovering = over } }
    }

    @ViewBuilder
    private var avatar: some View {
        if let room {
            ConversationAvatar(room: room, size: Self.avatarSize)
                .environment(\.showsAccountBadges, model.hasSeveralAccounts)
        } else {
            Color.clear.frame(width: Self.avatarSize, height: Self.avatarSize)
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
                        .foregroundStyle(lock.tint)
                        .padding(.leading, 8)
                        .padding(.trailing, 3)
                        .frame(maxHeight: .infinity)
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
                .frame(maxHeight: .infinity)
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .help("Show Details (⌘I)")
            .accessibilityLabel(Text("\(room?.name ?? ""), Details"))
        }
        .frame(maxWidth: 280)
        .frame(height: Self.pillHeight)
        .glassEffect(.regular, in: .capsule)
    }
}
