import AppKit
import SwiftUI
import XeniaCore

/// The sidebar's lists, in the order ⌘1 to ⌘9 reach them.
enum MacSidebarItems {
    static func all(_ model: AppModel) -> [SidebarItem] {
        if !model.hasSeveralAccounts, let only = model.accounts.first {
            return [.all, .accountKind(only.id, .chats), .accountKind(only.id, .rooms)] + model.organize.categories.map { .category($0.id) }
        }
        return [.all] + model.organize.categories.map { .category($0.id) } + model.accounts.map { .account($0.id) }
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

    /// Whose conversations the list shows, under its title: the account, or how many share it.
    static func subtitle(_ item: SidebarItem, model: AppModel) -> String {
        guard model.hasSeveralAccounts else { return "" }
        switch item {
        case .account: return ""
        case .accountKind(let id, _): return model.account(id)?.listName(among: model.accounts) ?? ""
        case .all, .category:
            let shown = model.accounts(in: item.source)
            if shown.count == 1, let only = shown.first { return only.listName(among: model.accounts) }
            return shown.isEmpty ? "" : AccountsCopy.accountCount(shown.count)
        }
    }
}

/// The sidebar, as Mail lists mailboxes: All Messages (with one account's chats and rooms under
/// it), the categories, then each account with its chats and rooms.
struct MacSidebar: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openSettings) private var openSettings
    @SceneStorage("xenia.expandedAccounts") private var expandedKeys = ""
    @SceneStorage("xenia.accountsShown") private var accountsShown = true
    @SceneStorage("xenia.categoriesShown") private var categoriesShown = true
    @State private var removing: AccountInfo?
    @State private var removeError: String?

    var body: some View {
        let navigation = model.navigation
        List(selection: Binding(get: { navigation.sidebar }, set: { if let item = $0 { navigation.sidebar = item } })) {
            Section {
                SidebarRow(source: .together, kind: nil, title: AccountsCopy.allMessages, symbol: "tray.2")
                .tag(SidebarItem.all)
                .contextMenu { markAllRead(.together, kind: nil) }
                // One account's chats and rooms sit under All Messages, as one mailbox's folders do.
                if !model.hasSeveralAccounts, let only = model.accounts.first {
                    kindRow(only.id, .chats)
                    kindRow(only.id, .rooms)
                }
            }
            if !model.organize.categories.isEmpty {
                Section(AccountsCopy.categories, isExpanded: $categoriesShown) {
                    ForEach(model.organize.categories) { category in
                        SidebarRow(
                            source: .category(category.id), kind: nil, title: category.name,
                            symbol: category.symbolName, tint: AnyShapeStyle(category.tint)
                        )
                        .tag(SidebarItem.category(category.id))
                        .contextMenu {
                            markAllRead(.category(category.id), kind: nil)
                            Divider()
                            Button(AccountsCopy.editCategories) { showSettings(.organize) }
                        }
                    }
                }
            }
            if model.hasSeveralAccounts {
                Section(AccountsCopy.accounts, isExpanded: $accountsShown) {
                    ForEach(model.accounts, id: \.id) { account in
                        DisclosureGroup(isExpanded: expanded(account.id)) {
                            kindRow(account.id, .chats, tint: AnyShapeStyle(.secondary))
                            kindRow(account.id, .rooms, tint: AnyShapeStyle(.secondary))
                        } label: {
                            accountRow(account)
                        }
                    }
                    .onMove(perform: move)
                }
            }
        }
        .listStyle(.sidebar)
        .confirmationDialog(
            AccountsCopy.removeTitle(removing?.displayTitle ?? ""),
            isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
            titleVisibility: .visible,
            presenting: removing
        ) { account in
            Button(model.removesEverywhere(account) ? AccountsCopy.removeEverywhere : AccountsCopy.remove, role: .destructive) {
                remove(account.id)
            }
        } message: { account in
            Text(SettingsCopy.removeWarning(
                account, backup: model.encryption[account.id]?.backup, isOnly: !model.hasSeveralAccounts,
                everywhere: model.removesEverywhere(account)
            ))
        }
        .errorAlert("Couldn’t Remove the Account", message: $removeError)
    }

    /// An account's chats or rooms: in the accent color at the top, quieter under an account's
    /// own color.
    private func kindRow(_ account: AccountId, _ kind: Scope, tint: AnyShapeStyle? = nil) -> some View {
        SidebarRow(source: .account(account), kind: kind, title: AccountsCopy.kindName(kind), symbol: FilterMenu.symbol(kind), tint: tint)
        .tag(SidebarItem.accountKind(account, kind))
        .contextMenu { markAllRead(.account(account), kind: kind) }
    }

    private func accountRow(_ account: AccountInfo) -> some View {
        let name = account.listName(among: model.accounts)
        return SidebarRow(
            source: .account(account.id), kind: nil, title: name,
            truncation: name == account.address ? .middle : .tail,
            status: SidebarStatus(account, connection: model.connectionNotices[account.id]),
            symbol: account.symbolName, tint: AnyShapeStyle(account.tint)
        )
        .help(account.address ?? name)
        .tag(SidebarItem.account(account.id))
        .contextMenu {
            markAllRead(.account(account.id), kind: nil)
            Divider()
            if account.needsSignIn {
                Button(AccountsCopy.signInAgainEllipsis) { model.navigation.sheet = .signInAgain(account.id) }
            }
            Button(AccountsCopy.accountSettings) { showSettings(.accounts, account: account.id) }
            Divider()
            Button(AccountsCopy.removeAccountEllipsis) { removing = account }
        }
    }

    private func markAllRead(_ source: ListSource, kind: Scope?) -> some View {
        let counts = model.list(source).list.unread
        let unread = switch kind {
        case .chats?: counts.chats
        case .rooms?: counts.rooms
        case nil: counts.total
        }
        return Button(AccountsCopy.markAllRead) {
            RoomActions(model: model).markAllRead(model.accounts(in: source).map(\.id), kind: kind)
        }
        .disabled(unread == 0)
    }

    private func showSettings(_ pane: SettingsPane, account: AccountId? = nil) {
        UserDefaults.standard.set(pane.rawValue, forKey: SettingsPane.storageKey)
        if let account { UserDefaults.standard.set(account, forKey: SettingsPane.accountKey) }
        openSettings()
    }

    private func move(_ source: IndexSet, to destination: Int) {
        var ids = model.accounts.map(\.id)
        ids.move(fromOffsets: source, toOffset: destination)
        model.reorderAccounts(ids)
    }

    private func remove(_ id: AccountId) {
        Task {
            do {
                try await model.removeAccount(id)
            } catch {
                removeError = Copy.error(error)
            }
        }
    }

    /// Accounts start folded; each remembers being opened, per window. Option-click opens or
    /// folds them all, as in Mail.
    private func expanded(_ id: AccountId) -> Binding<Bool> {
        Binding(
            get: { expandedKeys.split(separator: ",").contains { $0 == id } },
            set: { open in
                var keys = Set(expandedKeys.split(separator: ",").map(String.init))
                let ids = NSEvent.modifierFlags.contains(.option) ? model.accounts.map(\.id) : [id]
                if open { keys.formUnion(ids) } else { keys.subtract(ids) }
                expandedKeys = keys.sorted().joined(separator: ",")
            }
        )
    }
}

/// An account's trouble, shown after its name: a symbol, worded for the pointer and VoiceOver.
struct SidebarStatus: Equatable {
    let symbol: String
    let isUrgent: Bool
    let text: String

    init?(_ account: AccountInfo, connection: ConnectionState?) {
        if account.needsSignIn {
            (symbol, isUrgent, text) = ("exclamationmark.triangle.fill", true, AccountsCopy.signedOutTitle(nil))
            return
        }
        switch connection {
        case .offline?: (symbol, isUrgent) = ("bolt.horizontal.circle", false)
        case .error?: (symbol, isUrgent) = ("exclamationmark.triangle", false)
        case .connecting?: (symbol, isUrgent) = ("", false)
        case .connected?, nil: return nil
        }
        guard let words = connection.flatMap(ConnectionCopy.subtitle) else { return nil }
        text = words
    }

    var isConnecting: Bool { symbol.isEmpty }
}

/// One sidebar row: its symbol, its name, and on the trailing edge any trouble and its unread
/// count, with an @ when someone mentioned you. Reads its own list, so one list changing redraws
/// only its row.
private struct SidebarRow: View {
    let source: ListSource
    let kind: Scope?
    let title: String
    var truncation: Text.TruncationMode = .tail
    var status: SidebarStatus?
    let symbol: String
    /// The symbol's color; nil is the accent color.
    var tint: AnyShapeStyle?

    @Environment(AppModel.self) private var model
    @Environment(\.backgroundProminence) private var prominence

    var body: some View {
        let list = model.list(source).list
        let unread = switch kind {
        case .chats?: Int(list.unread.chats)
        case .rooms?: Int(list.unread.rooms)
        case nil: Int(list.unread.total)
        }
        let mentioned = unread > 0 && Self.mentions(in: list, kind: kind)
        Label {
            HStack(spacing: Theme.Spacing.xs) {
                Text(title)
                    .lineLimit(1)
                    .truncationMode(truncation)
                    .layoutPriority(1)
                Spacer(minLength: 0)
                // The size and inset of the system's own sidebar badge.
                HStack(spacing: Theme.Spacing.xs) {
                    if let status {
                        Group {
                            if status.isConnecting {
                                ProgressView().controlSize(.mini)
                            } else {
                                Image(systemName: status.symbol)
                                    .foregroundStyle(status.isUrgent && prominence != .increased ? AnyShapeStyle(.orange) : AnyShapeStyle(.secondary))
                            }
                        }
                        .help(status.text)
                        .transition(.opacity)
                    }
                    if unread > 0 {
                        HStack(spacing: 2) {
                            if mentioned {
                                Image(systemName: "at")
                                    .fontWeight(.semibold)
                                    .foregroundStyle(prominence == .increased ? AnyShapeStyle(.primary) : AnyShapeStyle(.orange))
                            }
                            Text(unread, format: .number)
                                .monospacedDigit()
                                .contentTransition(.numericText(value: Double(unread)))
                        }
                        .transition(.opacity)
                    }
                }
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .padding(.trailing, Theme.Spacing.xs)
                // The name gives way first: a count or a warning is never cut.
                .fixedSize()
                .layoutPriority(2)
                // Read once, in words, as the row's value.
                .accessibilityHidden(true)
            }
            .animation(Theme.Motion.flip, value: unread)
            .animation(Theme.Motion.flip, value: mentioned)
            .animation(Theme.Motion.flip, value: status)
        } icon: {
            // White on the selection's accent fill, as Mail's symbols turn.
            Image(systemName: symbol)
                .foregroundStyle(prominence == .increased ? AnyShapeStyle(.primary) : tint ?? AnyShapeStyle(.tint))
        }
        .accessibilityValue(Text(AccountsCopy.sidebarValue(unread: unread, mentioned: mentioned, status: status?.text)))
    }

    private static func mentions(in list: ConversationList, kind: Scope?) -> Bool {
        func counts(_ room: ConversationSummary) -> Bool {
            room.unreadKind == .mention && (kind == nil || room.scope == kind)
        }
        return list.pins.contains(where: counts) || list.rows.contains(where: counts)
    }
}

/// Where the list is, beside the sidebar button as Mail names a mailbox: the list's name, and
/// whose conversations it shows when that isn't obvious.
struct ListTitle: View {
    let title: String
    let subtitle: String

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(title)
                .font(.headline)
            if !subtitle.isEmpty {
                Text(subtitle)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
        }
        .lineLimit(1)
        .truncationMode(.tail)
        .padding(.horizontal, Theme.Spacing.xs)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }
}
