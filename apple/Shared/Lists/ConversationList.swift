import XeniaCore
import SwiftUI

/// One of the core's lists: every account together, a category's accounts, or one account. On
/// iPhone each row pushes the conversation; on the Mac the list is the sidebar's middle column
/// and selection shows the conversation beside it.
///
/// The core sends each list ready to draw (pins, rows, the Archived row, unread counts); this
/// only lays it out.
struct ConversationListView<Header: View>: View {
    let source: ListSource
    /// Shows the list's archived conversations instead of the list.
    var isArchive = false
    /// What scrolls with the rows above them (iPhone): category buttons, an account's title.
    @ViewBuilder var header: () -> Header

    @Environment(AppModel.self) private var model
    @State private var leaving: ConversationSummary?
    /// Counts swipe actions, so each one taps once (never synced changes).
    @State private var swipeFeedback = 0
    @Environment(\.allowsRowSwipes) private var allowsRowSwipes

    var body: some View {
        let box = model.list(source)
        let list = box.list
        let rows = isArchive ? model.visible(list.archived, inArchive: true) : model.visible(list.rows)
        let pins = isArchive ? [] : model.visible(list.pins)
        let showsArchive = !isArchive && list.showsArchiveRow
        let isLoading = !box.isLoaded && pins.isEmpty && rows.isEmpty
        // Rows keep a column for the dot only while one below the pins has something new;
        // pins show theirs beside the name.
        let anyUnread = rows.contains { model.shown($0).unreadKind != .none }

        List(selection: selection(pins)) {
            #if os(iOS)
            header()
                .listRowSeparator(.hidden)
                .listRowBackground(Color.clear)
                .listRowInsets(EdgeInsets(top: 0, leading: Theme.Spacing.l, bottom: Theme.Spacing.s, trailing: Theme.Spacing.l))
            #endif
            if !isArchive {
                ForEach(model.accounts(in: source).filter(\.needsSignIn), id: \.id) { account in
                    SignedOutBanner(account: account)
                        .listRowSeparator(.hidden)
                        .listRowBackground(Color.clear)
                        .listRowInsets(EdgeInsets(top: Theme.Spacing.s, leading: Theme.Spacing.m, bottom: Theme.Spacing.s, trailing: Theme.Spacing.m))
                        .selectionDisabled()
                }
                ForEach(VerifyDeviceBanner.accounts(model, in: source), id: \.id) { account in
                    VerifyDeviceBanner(account: account, namesAccount: model.accounts(in: source).count > 1)
                        .listRowSeparator(.hidden)
                        .listRowBackground(Color.clear)
                        .listRowInsets(EdgeInsets(top: Theme.Spacing.s, leading: Theme.Spacing.m, bottom: Theme.Spacing.s, trailing: Theme.Spacing.m))
                        .selectionDisabled()
                        .transition(.opacity)
                }
            }
            if !pins.isEmpty {
                PinnedConversations(rooms: pins) { leaving = $0 }
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: Theme.Spacing.s, leading: Theme.Spacing.s, bottom: Theme.Spacing.m, trailing: Theme.Spacing.s))
                    .selectionDisabled()
            }
            #if os(macOS)
            if isArchive {
                Button { model.navigation.isShowingArchive = false } label: {
                    Label("Back", systemImage: "chevron.backward")
                }
                .buttonStyle(.plain)
                .foregroundStyle(.tint)
                .selectionDisabled()
            }
            #endif
            if showsArchive {
                archiveLink(list.archive)
                    .listRowSeparator(.hidden, edges: .top)
                    .selectionDisabled()
            }
            if isLoading {
                // The list's own rows, blanked: the shape of what's coming, exactly.
                ForEach(LoadingRows.rooms, id: \.id) { room in
                    ConversationRow(room: room)
                        .redacted(reason: .placeholder)
                        .listRowSeparator(room.id == LoadingRows.rooms.first?.id ? .hidden : .automatic, edges: .top)
                        .conversationRowInsets(reservesUnreadSpace: false)
                        .selectionDisabled()
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            } else {
                rowsView(rows, anyUnread: anyUnread)
            }
        }
        .environment(\.reservesUnreadSpace, anyUnread)
        .environment(\.showsAccountBadges, model.hasSeveralAccounts && source.accountID == nil)
        // Faces for the rows below the fold, read from disk before they scroll in.
        .task(id: list.fingerprint) {
            let keys = (pins + rows).compactMap { room in room.avatarUrl.map { MediaLoader.avatarKey($0, points: Theme.Metrics.rowAvatar) } }
            await model.media.warmAvatars(keys)
        }
        #if os(macOS)
        .listStyle(.sidebar)
        #else
        .listStyle(.plain)
        // Only small changes: as the list first arrives, or catches up, rows would fly in from
        // nowhere or slide over each other.
        .animation(model.animatesListChanges ? Theme.Motion.row : nil, value: list.fingerprint)
        .animation(Theme.Motion.row, value: model.pending)
        .sensoryFeedback(.selection, trigger: swipeFeedback)
        #endif
        .overlay {
            ListPlaceholder(source: source, isEmpty: !isLoading && pins.isEmpty && rows.isEmpty && !showsArchive, isArchive: isArchive)
        }
        .leaveConfirmation($leaving)
    }

    @ViewBuilder
    private func rowsView(_ rooms: [ConversationSummary], anyUnread: Bool) -> some View {
        let selected = model.navigation.selected
        ForEach(Array(rooms.enumerated()), id: \.element.ref) { index, room in
            let next = rooms.indices.contains(index + 1) ? rooms[index + 1].ref : nil
            row(room, separator: next != nil && room.ref != selected && next != selected)
                .contextMenu { RoomContextMenu(room: room, confirmLeave: { leaving = $0 }) }
                .tag(room.ref)
                .listRowSeparator(index == 0 ? .hidden : .automatic, edges: .top)
                .conversationRowInsets(reservesUnreadSpace: anyUnread)
                #if os(macOS)
                .springLoaded(isInvite: room.isInvite) { files in
                    let navigation = model.navigation
                    if !files.isEmpty { navigation.droppedFiles = DroppedFiles(conversation: room.ref, urls: files) }
                    navigation.selected = room.ref
                }
                #else
                // The list keeps each row's separator where it first measured it; a new identity
                // when the dot space comes or goes moves the separator with the text.
                .id(anyUnread ? room.ref.key : room.ref.key + ".flush")
                #endif
                // A two-finger swipe on the Mac, as in Messages and Mail there; the context menu
                // and the menu bar hold the same actions.
                .swipeActions(edge: .leading) {
                    if !room.isInvite, allowsRowSwipes { leadingSwipes(room) }
                }
                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                    if !room.isInvite, allowsRowSwipes { trailingSwipes(room) }
                }
        }
    }

    /// As in Messages: a full swipe marks it read or unread; the shorter pull also offers a pin.
    @ViewBuilder
    private func leadingSwipes(_ room: ConversationSummary) -> some View {
        let actions = RoomActions(model: model)
        let can = actions.can(room)
        let shown = model.shown(room)
        if shown.isUnread || can?.markedUnread == true {
            Button(shown.isUnread ? "Read" : "Unread",
                   systemImage: shown.isUnread ? "checkmark.message.fill" : "message.badge.fill") {
                swipeFeedback += 1
                actions.toggleRead(room)
            }
            .tint(.blue)
        }
        if !room.isArchived, can?.pins == true {
            Button(shown.isPinned ? "Unpin" : "Pin", systemImage: shown.isPinned ? "pin.slash.fill" : "pin.fill") {
                swipeFeedback += 1
                actions.togglePinned(room)
            }
            .tint(.yellow)
        }
    }

    @ViewBuilder
    private func trailingSwipes(_ room: ConversationSummary) -> some View {
        let actions = RoomActions(model: model)
        let can = actions.can(room)
        Button(room.isDm ? "Delete" : "Leave", systemImage: "trash.fill", role: .destructive) {
            leaving = room
        }
        if can?.archive == true {
            Button(room.isArchived ? "Unarchive" : "Archive",
                   systemImage: room.isArchived ? "tray.and.arrow.up.fill" : "archivebox.fill") {
                swipeFeedback += 1
                actions.toggleArchived(room)
            }
            .tint(.gray)
        }
        if can?.notificationModes == true {
            let muted = model.shown(room).isMuted
            Button(muted ? "Unmute" : "Mute", systemImage: muted ? "bell.fill" : "bell.slash.fill") {
                swipeFeedback += 1
                actions.toggleMute(room)
            }
            .tint(.indigo)
        }
    }

    /// On iPhone it pushes the archive; in the Mac's sidebar the archive takes the list's place.
    @ViewBuilder
    private func archiveLink(_ summary: ArchiveSummary) -> some View {
        #if os(macOS)
        Button { model.navigation.isShowingArchive = true } label: {
            ArchivedRow(summary: summary)
        }
        .buttonStyle(.plain)
        #else
        NavigationLink(value: Route.archived(source)) {
            ArchivedRow(summary: summary)
        }
        .conversationRowInsets(reservesUnreadSpace: false)
        #endif
    }

    private func selection(_ pins: [ConversationSummary]) -> Binding<ConversationRef?>? {
        #if os(macOS)
        // A pin marks itself with a ring; the list leaves the pins' row unhighlighted.
        let navigation = model.navigation
        let pinned = Set(pins.map(\.ref))
        return Binding(
            get: { navigation.selected.flatMap { pinned.contains($0) ? nil : $0 } },
            set: { ref in
                if ref == nil, let selected = navigation.selected, pinned.contains(selected) { return }
                navigation.selected = ref
            }
        )
        #else
        nil
        #endif
    }

    @ViewBuilder
    private func row(_ room: ConversationSummary, separator: Bool = false) -> some View {
        #if os(macOS)
        ConversationRow(room: room, showsSeparator: separator)
        #else
        NavigationLink(value: Route.conversation(room.ref)) {
            ConversationRow(room: room)
        }
        .navigationLinkIndicatorVisibility(.hidden)
        #endif
    }
}

extension ConversationListView where Header == EmptyView {
    init(source: ListSource, isArchive: Bool = false) {
        self.init(source: source, isArchive: isArchive) { EmptyView() }
    }
}

extension AppModel {
    /// The list as it's drawn, top to bottom: pins, then the rest.
    func visibleOrder(_ source: ListSource) -> [ConversationSummary] {
        let list = list(source).list
        return visible(list.pins) + visible(list.rows)
    }

    /// The conversation `offset` rows away from `current`, as the menu bar's Next and Previous
    /// move: wrapping at the ends, never onto invitations.
    func neighbor(of current: ConversationRef?, by offset: Int, in source: ListSource) -> ConversationRef? {
        let order = visibleOrder(source).filter { !$0.isInvite }.map(\.ref)
        guard !order.isEmpty else { return nil }
        guard let current, let at = order.firstIndex(of: current) else {
            return offset > 0 ? order.first : order.last
        }
        return order[(at + offset % order.count + order.count) % order.count]
    }
}

private extension View {
    func conversationRowInsets(reservesUnreadSpace: Bool) -> some View {
        #if os(iOS)
        // Messages' measurements: the dot in the margin, 11 points above and below. Caught up,
        // there's no dot, and rows start at the page margin like the title above them.
        listRowInsets(EdgeInsets(top: 11, leading: reservesUnreadSpace ? 6 : Theme.Spacing.l, bottom: 11, trailing: Theme.Spacing.l))
        #else
        self
        #endif
    }
}

#if os(macOS)
private extension View {
    /// Files dragged over a row open its conversation after a moment, as Finder springs folders
    /// open. Dropped on the row, they're sent there, as dropping them on the conversation would.
    func springLoaded(isInvite: Bool, open: @escaping (_ dropped: [URL]) -> Void) -> some View {
        modifier(SpringLoading(isInvite: isInvite, open: open))
    }
}

private struct SpringLoading: ViewModifier {
    /// An invitation opens, but has nowhere to send files until it's accepted.
    let isInvite: Bool
    let open: ([URL]) -> Void
    @State private var pending: Task<Void, Never>?

    func body(content: Content) -> some View {
        content
            .dropDestination(for: URL.self) { urls, _ in
                pending?.cancel()
                // A bubble dragged out of a conversation isn't a new file.
                let files = isInvite ? [] : urls.filter { $0.isFileURL && !AttachmentActions.isOwnDrag($0) }
                open(files)
                return !files.isEmpty
            } isTargeted: { targeted in
                pending?.cancel()
                guard targeted else { return }
                pending = Task {
                    try? await Task.sleep(for: .milliseconds(600))
                    guard !Task.isCancelled else { return }
                    open([])
                    NSHapticFeedbackManager.defaultPerformer.perform(.levelChange, performanceTime: .now)
                }
            }
    }
}
#endif

/// Stand-ins drawn blank while the list loads, with names and previews of varied lengths.
private enum LoadingRows {
    static let rooms: [ConversationSummary] = [
        ("Maya Okafor", "Sounds good, see you then"), ("Alex Chen", "Final check with the window closed"),
        ("Saturday Walks", "Of course! The more the merrier"), ("Sam Reyes", "Running a few minutes late"),
        ("Priya Natarajan", "Could it wait until they try"), ("Jordan Blake", "I have one! Big blue one"),
        ("Book Club", "Next month we’re reading the one"), ("Design Crit", "Crit moved to three"),
        ("Coffee Chat", "Group meets on Friday"), ("Community Garden", "Tomatoes are finally in"),
    ].enumerated().map { index, item in
        .standIn(item.0, id: "loading-\(index)", preview: .message(sender: nil, body: .text(text: item.1), mentionsMe: false, isOwn: false))
    }
}
