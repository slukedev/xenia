import XeniaCore
import SwiftUI
import UIKit

/// iPad at full width: the list in a sidebar, the open conversation beside it. It keeps iPhone's
/// navigation (a stack per list), so a window narrowed to the iPhone layout and widened again
/// stays where it was: the stack's first screen fills the detail column, the rest push over it.
struct PadRootView: View {
    static let isPad = UIDevice.current.userInterfaceIdiom == .pad

    /// Lists of threads and mentions open as popovers from their buttons, as on the Mac, rather
    /// than as sheets.
    static func usesPopovers(_ sizeClass: UserInterfaceSizeClass?) -> Bool {
        isPad && sizeClass == .regular
    }

    @Environment(AppModel.self) private var model
    @State private var search = SearchModel()
    @State private var isSearching = false
    @State private var columns = NavigationSplitViewVisibility.all

    private var scope: Scope {
        model.isUnified || model.navigation.tab == .chats ? .chats : .rooms
    }

    var body: some View {
        @Bindable var navigation = model.navigation
        let scope = scope
        NavigationSplitView(columnVisibility: $columns) {
            PadSidebar(scope: scope, search: search, isSearching: $isSearching)
                .navigationSplitViewColumnWidth(min: 320, ideal: 380, max: 480)
        } detail: {
            PadDetail(path: scope == .chats ? $navigation.chatsPath : $navigation.roomsPath, scope: scope)
        }
        .sheet(item: $navigation.sheet) { sheet in
            SheetContent(sheet: sheet)
        }
        .errorAlert("Something Went Wrong", message: Bindable(model).errorMessage)
        .verificationSheet(isHost: model.navigation.sheet == nil)
        .onChange(of: model.navigation.openRoomID) {
            model.pushNotificationContext()
        }
        .onChange(of: navigation.tab) {
            navigation.isShowingArchive = false
        }
        // From the iPhone layout, the archive may be open as a screen: here it's the sidebar's.
        .onAppear { takeArchiveIntoSidebar() }
        .onChange(of: navigation.chatsPath) { takeArchiveIntoSidebar() }
        .onChange(of: navigation.roomsPath) { takeArchiveIntoSidebar() }
        // Siri and Spotlight's "Search in Xenia", or ⌘K: the sidebar's search field takes the words.
        .onChange(of: model.navigation.everythingQuery, initial: true) { _, query in
            guard let query else { return }
            navigation.everythingQuery = nil
            navigation.sheet = nil
            navigation.tab = .chats
            if !query.isEmpty { search.query = query }
            columns = .all
            isSearching = true
        }
        .background {
            Button("Search Everything") { model.navigation.everythingQuery = "" }
                .keyboardShortcut("k")
                .opacity(0)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }

    private func takeArchiveIntoSidebar() {
        let navigation = model.navigation
        if case .archived = navigation.chatsPath.first {
            navigation.chatsPath.removeFirst()
            navigation.isShowingArchive = navigation.tab == .chats
        }
        if case .archived = navigation.roomsPath.first {
            navigation.roomsPath.removeFirst()
            navigation.isShowingArchive = navigation.tab == .rooms
        }
    }
}

/// The list, with Chats and Rooms as a picker above it rather than tabs below.
private struct PadSidebar: View {
    let scope: Scope
    let search: SearchModel
    @Binding var isSearching: Bool

    @Environment(AppModel.self) private var model

    private var title: LocalizedStringKey {
        if model.navigation.isShowingArchive { return "Archived" }
        return model.isUnified ? "Messages" : scope == .chats ? "Chats" : "Rooms"
    }

    var body: some View {
        @Bindable var search = search
        @Bindable var navigation = model.navigation
        VStack(spacing: 0) {
            if !model.isUnified {
                Picker("Show", selection: $navigation.tab) {
                    Text("Chats").tag(Navigation.Tab.chats)
                    Text("Rooms").tag(Navigation.Tab.rooms)
                }
                .pickerStyle(.segmented)
                .padding(.horizontal, Theme.Spacing.m)
                .padding(.bottom, Theme.Spacing.s)
            }
            Group {
                if search.trimmed.isEmpty {
                    ConversationList(scope: scope, isArchive: navigation.isShowingArchive)
                } else {
                    SearchResultsList(search: search) { roomID, scope, eventID in
                        navigation.open(roomID: roomID, scope: scope, eventID: eventID)
                        search.query = ""
                        isSearching = false
                    }
                }
            }
            .environment(\.listIsSidebar, true)
        }
        .navigationTitle(title)
        .navigationSubtitle(ConnectionCopy.subtitle(model.connectionNotice) ?? "")
        .searchable(text: $search.query, isPresented: $isSearching, placement: .sidebar, prompt: "Search")
        .task(id: search.query) { await search.run(model: model) }
        .toolbar { ListToolbar(scope: scope) }
    }
}

/// The open conversation, and whatever was pushed from it (details, search), in its own stack.
private struct PadDetail: View {
    @Binding var path: [Route]
    let scope: Scope

    @Environment(AppModel.self) private var model

    var body: some View {
        if let first = path.first, first.roomID.map({ model.room($0) != nil || !model.roomsLoaded }) ?? true {
            NavigationStack(path: rest(after: first)) {
                PadRouteView(route: first, path: $path)
                    .navigationDestination(for: Route.self) { route in
                        PadRouteView(route: route, path: $path)
                    }
            }
            .id(first)
        } else if !model.roomsLoaded && model.rooms.isEmpty {
            // Launching: wait quietly rather than flash "No Chat Selected".
            Color.clear
        } else {
            NoConversationSelected(scope: scope)
        }
    }

    /// The screens pushed over the first one.
    private func rest(after first: Route) -> Binding<[Route]> {
        Binding(
            get: { Array(path.dropFirst()) },
            set: { path = [first] + $0 }
        )
    }
}

private struct NoConversationSelected: View {
    let scope: Scope
    @Environment(AppModel.self) private var model

    var body: some View {
        ContentUnavailableView {
            Label(scope == .chats ? "No Chat Selected" : "No Room Selected", systemImage: scope == .chats ? "bubble.left.and.bubble.right" : "number")
        } description: {
            Text(scope == .chats ? "Choose a chat in the sidebar, or start a new one." : "Choose a room in the sidebar, or browse your server’s rooms.")
        } actions: {
            if scope == .chats {
                Button("New Message") { model.navigation.sheet = .newMessage }
            } else {
                Button("Browse Rooms") { model.navigation.sheet = .browseRooms }
            }
        }
    }
}

/// A route in the detail column. Conversations use the whole width; details and search keep a
/// readable one, as Settings does on iPad.
private struct PadRouteView: View {
    let route: Route
    @Binding var path: [Route]

    var body: some View {
        switch route {
        case .conversation, .message:
            RouteView(route: route, path: $path)
        case .info, .search, .archived:
            RouteView(route: route, path: $path)
                .modifier(ReadableWidth())
        }
    }
}

/// A form or list no wider than reads well, centered in the column on the grouped background.
private struct ReadableWidth: ViewModifier {
    func body(content: Content) -> some View {
        content
            .frame(maxWidth: 720)
            .frame(maxWidth: .infinity)
            .background(Color(uiColor: .systemGroupedBackground))
    }
}
