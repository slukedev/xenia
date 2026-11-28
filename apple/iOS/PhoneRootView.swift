import XeniaCore
import SwiftUI

/// iPhone: the conversations, all accounts together (with category buttons when there are
/// categories) or a page per account under a floating tab bar. One stack pushes conversations
/// over either. The search field searches everything: conversations, people, public rooms and
/// messages, in every account.
struct PhoneRootView: View {
    @Environment(AppModel.self) private var model
    /// Here so ⌘K and Siri can hand search words before it has ever been shown.
    @State private var search = SearchModel()
    @State private var isSearching = false
    @State private var pager = PagerState()
    @SceneStorage("xenia.page") private var savedPage = ""
    @SceneStorage("xenia.category") private var savedCategory = ""

    /// Pages only make sense with more than one account; with one, it's the one list.
    private var isPaged: Bool {
        model.organize.mode == .byAccount && model.accounts.count > 1
    }

    /// The list on screen.
    private var source: ListSource {
        if isPaged, let page = model.navigation.page ?? model.accounts.first?.id { return .account(page) }
        if let category = model.navigation.category { return .category(category) }
        return .together
    }

    var body: some View {
        @Bindable var navigation = model.navigation
        let source = source
        NavigationStack(path: $navigation.path) {
            Group {
                if !search.trimmed.isEmpty {
                    SearchResultsList(search: search) { ref, eventID in
                        navigation.path.append(eventID.map { .message(ref, eventID: $0) } ?? .conversation(ref))
                    }
                } else if isPaged {
                    AccountPager(pager: pager, isSearching: $isSearching)
                } else {
                    ConversationListView(source: source) {
                        VStack(spacing: Theme.Spacing.m) {
                            if !model.organize.categories.isEmpty {
                                CategoryBar()
                            }
                            FilterChips()
                        }
                        .animation(Theme.Motion.row, value: model.query)
                    }
                }
            }
            .navigationTitle(title)
            .navigationSubtitle(subtitle(for: source) ?? "")
            .toolbarTitleDisplayMode(isPaged && search.trimmed.isEmpty ? .inline : .automatic)
            .searchable(text: $search.query, isPresented: $isSearching, placement: .navigationBarDrawer(displayMode: .automatic), prompt: "Search")
            .task(id: search.query) { await search.run(model: model) }
            .toolbar { ListToolbar(source: source, isPaged: isPaged && search.trimmed.isEmpty, pager: pager) }
            .navigationDestination(for: Route.self) { route in
                RouteView(route: route)
            }
        }
        .sheet(item: $navigation.sheet) { sheet in
            SheetContent(sheet: sheet)
        }
        .errorAlert("Something Went Wrong", message: Bindable(model).errorMessage)
        .verificationSheet(isHost: model.navigation.sheet == nil)
        .onChange(of: model.navigation.openConversation) {
            model.pushNotificationContext()
        }
        // Siri and Spotlight's "Search in Xenia", or ⌘K: the search field takes the words.
        .onChange(of: model.navigation.everythingQuery, initial: true) { _, query in
            guard let query else { return }
            navigation.everythingQuery = nil
            navigation.sheet = nil
            navigation.path = []
            // ⌘K brings no words: whatever was being searched stays.
            if !query.isEmpty { search.query = query }
            isSearching = true
        }
        .onChange(of: model.navigation.page) { _, page in savedPage = page ?? "" }
        .onChange(of: model.navigation.category) { _, category in savedCategory = category ?? "" }
        .onAppear {
            if model.navigation.page == nil, !savedPage.isEmpty, model.account(savedPage) != nil {
                model.navigation.page = savedPage
            }
            if model.navigation.category == nil, !savedCategory.isEmpty {
                model.navigation.category = savedCategory
            }
        }
        .background {
            // ⌘K from a hardware keyboard, listed when ⌘ is held as on the Mac.
            Button("Search Everything") { model.navigation.everythingQuery = "" }
                .keyboardShortcut("k")
                .opacity(0)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }

    private var title: String {
        if isPaged, let account = model.account(model.navigation.page) ?? model.accounts.first {
            return account.displayTitle
        }
        return AccountsCopy.messages
    }

    private func subtitle(for source: ListSource) -> String? {
        guard let notice = model.connectionNotice(for: source) else { return nil }
        return AccountsCopy.connection(notice.state, account: notice.account?.displayTitle)
    }
}

/// The toolbar over the lists: you (Settings) at the leading edge; the filter and compose at the
/// trailing edge.
private struct ListToolbar: ToolbarContent {
    let source: ListSource
    let isPaged: Bool
    let pager: PagerState
    @Environment(AppModel.self) private var model

    /// Something in Settings wants attention: an account to sign in again, a device to verify or
    /// a backup to set up. The photo carries an orange dot.
    private var needsAttention: Bool {
        model.accounts.contains { account in
            if account.needsSignIn { return true }
            guard account.capabilities.keyBackup, let encryption = model.encryption[account.id] else { return false }
            return encryption.backup == .off || encryption.backup == .needsKey || !encryption.isDeviceVerified
        }
    }

    var body: some ToolbarContent {
        ToolbarItem(placement: .topBarLeading) {
            Button {
                model.navigation.sheet = .settings
            } label: {
                if let account = model.accounts.first {
                    AvatarView(name: account.displayName ?? account.displayTitle, seed: account.seed, url: account.avatarUrl, size: 30, account: account.id)
                        .overlay(alignment: .bottomTrailing) {
                            if needsAttention {
                                Circle().fill(.orange).frame(width: 9, height: 9)
                                    .overlay { Circle().strokeBorder(.background, lineWidth: 1.5) }
                            }
                        }
                } else {
                    Image(systemName: "person.crop.circle")
                }
            }
            .accessibilityLabel(Text("Settings"))
            .accessibilityValue(needsAttention ? Text("Needs Attention") : Text(verbatim: ""))
        }
        if isPaged {
            // The page's own title says which account; once it scrolls away, the bar does.
            ToolbarItem(placement: .principal) {
                PagerTitle(pager: pager)
            }
        }
        ToolbarItemGroup(placement: .topBarTrailing) {
            FilterMenu(source: source)
            ComposeMenu(account: source.accountID)
        }
    }
}

/// What each route shows on iPhone.
private struct RouteView: View {
    let route: Route

    @Environment(AppModel.self) private var model

    var body: some View {
        switch route {
        case .conversation(let ref):
            PhoneConversationScreen(ref: ref, focus: .live)
        case .message(let ref, let eventID):
            PhoneConversationScreen(ref: ref, focus: .event(eventId: eventID))
        case .info(let ref):
            ConversationInfoView(
                ref: ref,
                openThreads: {
                    // Back to the conversation, with its threads listed over it.
                    let navigation = model.navigation
                    if navigation.path.last == .info(ref) { navigation.path.removeLast() }
                    navigation.threadsConversation = ref
                },
                openSearch: { model.navigation.path.append(.search(ref)) }
            )
            .environment(\.accountID, ref.accountId)
        case .search(let ref):
            ConversationSearchView(ref: ref) { eventID in
                model.navigation.path.append(.message(ref, eventID: eventID))
            }
            .environment(\.accountID, ref.accountId)
        case .archived(let source):
            ConversationListView(source: source, isArchive: true)
                .navigationTitle("Archived")
        }
    }
}

/// A conversation on iPhone: the person or room at the top (tap for details), threads beside.
private struct PhoneConversationScreen: View {
    let ref: ConversationRef
    let focus: TimelineFocus

    @Environment(AppModel.self) private var model
    @State private var showingMentions = false
    @State private var showingEncryption = false
    @State private var chosenMention: MentionDestination?

    var body: some View {
        let room = model.conversation(ref)
        let account = model.account(ref.accountId)
        Group {
            if account == nil {
                // Its account was removed while it was open: the stack is going back past it.
                Color.clear
            } else {
                ConversationView(ref: ref, focus: focus) { root in
                    model.navigation.openThread(ref, root: root)
                }
                .threadPresentation(ref)
            }
        }
        .environment(\.accountID, ref.accountId)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                ConversationHeader(room: room, encryption: model.encryptionState(ref)) {
                    model.navigation.path.append(.info(ref))
                } openEncryption: {
                    showingEncryption = true
                }
            }
            if room?.isInvite != true {
                if account?.capabilities.threads == true {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Threads", systemImage: "bubble.left.and.text.bubble.right") {
                            model.navigation.threadsConversation = ref
                        }
                        .accessibilityLabel(Text("Show All Threads"))
                    }
                }
                // In a chat with one person, every message is to you: nothing to list.
                if room?.isDm != true, account?.capabilities.mentionsList == true {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button { showingMentions = true } label: {
                            MentionsButtonLabel(unread: room?.mentionCount ?? 0)
                        }
                    }
                }
            }
        }
        .background {
            // ⌘F from a hardware keyboard searches this conversation, as on the Mac.
            if room?.isInvite != true, account?.capabilities.messageSearch == true {
                Button("Search in Conversation") { model.navigation.path.append(.search(ref)) }
                    .keyboardShortcut("f")
                    .opacity(0)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
        }
        .sheet(isPresented: $showingMentions, onDismiss: openChosenMention) {
            NavigationStack {
                MentionListView(ref: ref) { destination in
                    // Goes there once the sheet is gone: one presentation at a time.
                    chosenMention = destination
                    showingMentions = false
                }
                .navigationTitle("Mentions")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done", role: .close) { showingMentions = false }
                    }
                }
            }
            .environment(\.accountID, ref.accountId)
            .presentationDetents([.medium, .large])
        }
        .sheet(isPresented: $showingEncryption) {
            EncryptionSummary(ref: ref)
                .presentationDetents([.medium, .large])
        }
        .continuesOnOtherDevices(room)
        .onAppear { model.pushNotificationContext() }
    }

    private func openChosenMention() {
        guard let destination = chosenMention else { return }
        chosenMention = nil
        switch destination {
        case .message(let eventID):
            model.navigation.path.append(.message(ref, eventID: eventID))
        case .thread(let root):
            model.navigation.openThread(ref, root: root)
        }
    }
}

/// As in Messages: the photo, and under it the name on a little glass pill, so it reads over
/// bubbles scrolling beneath. The photo and name open Details; the lock on the pill, closed or
/// open, opens the conversation's encryption.
private struct ConversationHeader: View {
    let room: ConversationSummary?
    let encryption: EncryptionState?
    let openDetails: () -> Void
    let openEncryption: () -> Void

    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(spacing: -4) {
            if let room {
                Button(action: openDetails) {
                    ConversationAvatar(room: room, size: Theme.Metrics.headerAvatar + 8)
                        .environment(\.showsAccountBadges, model.hasSeveralAccounts)
                }
                .buttonStyle(.plain)
                .accessibilityHidden(true)
                .zIndex(1)
            }
            HStack(spacing: 0) {
                if let lock = EncryptionLock(encryption) {
                    Button(action: openEncryption) {
                        Image(systemName: lock.symbol)
                            .font(.system(size: 9, weight: .semibold))
                            .foregroundStyle(.secondary)
                            .padding(.leading, 8)
                            .padding(.trailing, 3)
                            .padding(.vertical, 3)
                            .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(Text(lock.label))
                    .accessibilityHint(Text(EncryptionCopy.title))
                }
                Button(action: openDetails) {
                    HStack(spacing: 3) {
                        Text(room?.name ?? "")
                            .font(.caption.weight(.semibold))
                            .lineLimit(1)
                        Image(systemName: "chevron.forward")
                            .font(.system(size: 8, weight: .bold))
                            .foregroundStyle(.secondary)
                    }
                    .padding(.leading, EncryptionLock(encryption) == nil ? 8 : 0)
                    .padding(.trailing, 8)
                    .padding(.vertical, 3)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text("\(room?.name ?? ""), Details"))
            }
            .foregroundStyle(.primary)
            .glassEffect(.regular, in: .capsule)
        }
        .frame(maxWidth: 220)
    }
}
