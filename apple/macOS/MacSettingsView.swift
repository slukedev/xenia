import XeniaCore
import SwiftUI

enum SettingsPane: String {
    case general, accounts, organize, notifications, privacy
    static let storageKey = "xenia.settings.pane"
    /// The account Accounts should show next (the sidebar's Account Settings…).
    static let accountKey = "xenia.settings.account"
}

/// Xenia Settings on the Mac: a pane per area, each opening on where it stands. Accounts lists
/// every account beside the chosen one's details, as Mail's Accounts pane does.
struct MacSettingsView: View {
    @Environment(AppModel.self) private var model
    @AppStorage(SettingsPane.storageKey) private var pane = SettingsPane.general

    var body: some View {
        TabView(selection: $pane) {
            Tab("General", systemImage: "gearshape", value: .general) {
                GeneralPane()
            }
            Tab(model.hasSeveralAccounts ? AccountsCopy.accounts : AccountsCopy.account, systemImage: "at", value: .accounts) {
                if model.hasSeveralAccounts || model.accounts.isEmpty {
                    AccountsPane()
                } else if let only = model.accounts.first {
                    OnlyAccountPane(accountID: only.id)
                }
            }
            if model.showsOrganize {
                Tab(AccountsCopy.organize, systemImage: "square.grid.2x2", value: .organize) {
                    Form { OrganizeSections() }.settingsPane()
                }
            }
            Tab("Notifications", systemImage: "bell.badge", value: .notifications) {
                Form { NotificationSettingsSections() }.settingsPane()
            }
            Tab("Privacy", systemImage: "hand.raised", value: .privacy) {
                PrivacyPane()
            }
        }
        .verificationSheet(isHost: model.verification?.fromSettings == true)
        .task { await model.refreshNotificationPermission() }
    }
}

private struct GeneralPane: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Form {
            SettingsHero(
                Text("General"),
                subtitle: Text(SettingsCopy.conversationsHero(membership: model.preferences.showMembershipChanges)).foregroundStyle(.secondary),
                systemImage: "gearshape.fill", tint: .gray
            )
            ConversationSettingsSections()
            CloudSyncSection()
            StorageSection()
            AboutSection()
        }
        .settingsPane()
    }
}

/// The account panes keep the other panes' width and grow as tall as the window is made.
private extension View {
    func accountsPaneFrame() -> some View {
        frame(width: SettingsPaneLayout.width)
            .frame(minHeight: 440, idealHeight: 620, maxHeight: .infinity)
    }
}

/// Every account in a list, and the chosen one's details beside it, as Internet Accounts and
/// Mail set them: + and − under the list.
private struct AccountsPane: View {
    @Environment(AppModel.self) private var model
    @State private var selection: AccountId?
    @State private var confirmingRemove = false
    @State private var removing = false
    @AppStorage(SettingsPane.accountKey) private var requested = ""

    private static let listWidth: CGFloat = 220

    var body: some View {
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                List(selection: $selection) {
                    ForEach(model.accounts, id: \.id) { account in
                        SettingsAccountRow(account: account)
                            .tag(account.id)
                            .listRowSeparator(.hidden)
                    }
                    .onMove { source, destination in
                        var ids = model.accounts.map(\.id)
                        ids.move(fromOffsets: source, toOffset: destination)
                        model.reorderAccounts(ids)
                    }
                }
                // Inset, not sidebar: a sidebar list reaches up under the toolbar and splits it.
                .listStyle(.inset)
                .scrollContentBackground(.hidden)
                Divider()
                ListEditButtons(
                    add: AccountsCopy.addAccount,
                    remove: AccountsCopy.removeAccount,
                    canRemove: selection != nil && !removing,
                    onAdd: {
                        model.navigation.sheet = .addAccount
                        model.showMainWindow()
                    },
                    onRemove: { confirmingRemove = true }
                )
            }
            .frame(width: Self.listWidth)
            // A rule drawn by the list column itself stays below the toolbar; a Divider between
            // the columns is stretched up under it with the scroll views.
            .overlay(alignment: .trailing) { Divider() }
            Group {
                if let selection, model.account(selection) != nil {
                    AccountPage(accountID: selection, isPushed: false)
                        .id(selection)
                } else {
                    ContentUnavailableView(AccountsCopy.addAccount, systemImage: "at")
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .accountsPaneFrame()
        .deviceAlerts()
        .removeAccountDialog(selection.flatMap(model.account), isPresented: $confirmingRemove, removing: $removing)
        .onAppear { if selection == nil { selection = model.accounts.first?.id } }
        .onChange(of: requested, initial: true) { _, id in
            guard !id.isEmpty else { return }
            if model.account(id) != nil { selection = id }
            requested = ""
        }
        .onChange(of: model.accounts.map(\.id)) { _, ids in
            if let selection, !ids.contains(selection) { self.selection = ids.first }
        }
    }
}

/// An account in the list: its photo wearing its badge, its name, and its address, or what
/// needs doing when something does.
private struct SettingsAccountRow: View {
    let account: AccountInfo
    @Environment(\.backgroundProminence) private var prominence

    var body: some View {
        let status = AccountsCopy.status(account)
        let address = account.address.flatMap { $0 == account.displayTitle ? nil : $0 }
        HStack(spacing: Theme.Spacing.s) {
            AvatarView(name: account.displayName ?? account.displayTitle, seed: account.seed, url: account.avatarUrl, size: 30, account: account.id)
                .overlay(alignment: .bottomTrailing) {
                    AccountBadge(tint: account.tint, symbol: account.symbolName, side: 12)
                        .offset(x: 3, y: 3)
                }
            VStack(alignment: .leading, spacing: 1) {
                Text(account.displayTitle)
                    .lineLimit(1)
                Text(status ?? address ?? AccountsCopy.networkName(account.network))
                    .font(.caption)
                    // Orange ink would vanish on the selection.
                    .foregroundStyle(status != nil && prominence != .increased ? AnyShapeStyle(.ink(.orange)) : AnyShapeStyle(.secondary))
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
        .padding(.vertical, Theme.Spacing.xxs)
        .accessibilityElement(children: .combine)
    }
}

/// The small + and − under a list, as System Settings sets them.
private struct ListEditButtons: View {
    let add: String
    let remove: String
    let canRemove: Bool
    let onAdd: () -> Void
    let onRemove: () -> Void

    var body: some View {
        HStack(spacing: 0) {
            button(remove: false)
            Divider().frame(height: 16)
            button(remove: true)
                .disabled(!canRemove)
            Spacer()
        }
        .buttonStyle(.borderless)
        .padding(.horizontal, Theme.Spacing.xs)
        .padding(.vertical, Theme.Spacing.xxs)
    }

    private func button(remove isRemove: Bool) -> some View {
        let title = isRemove ? remove : add
        return Button(action: isRemove ? onRemove : onAdd) {
            Image(systemName: isRemove ? "minus" : "plus")
                .fontWeight(.medium)
                .frame(width: 28, height: 24)
                .contentShape(.rect)
        }
        .help(title)
        .accessibilityLabel(Text(title))
    }
}

/// The one account's details, without a list of one beside them. Add Account sits under them,
/// where the list's add button would be.
private struct OnlyAccountPane: View {
    let accountID: AccountId
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(spacing: 0) {
            AccountPage(accountID: accountID, isPushed: false)
            Divider()
            HStack {
                Button(AccountsCopy.addAccountEllipsis) {
                    model.navigation.sheet = .addAccount
                    model.showMainWindow()
                }
                Spacer()
            }
            .padding(Theme.Spacing.m)
        }
        .accountsPaneFrame()
        .deviceAlerts()
    }
}

private struct PrivacyPane: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Form {
            SettingsHero(
                Text("Privacy"),
                subtitle: Text(SettingsCopy.privacyHero(
                    receipts: model.preferences.sendReadReceipts, typing: model.preferences.sendTypingNotifications,
                    blocked: model.blockedCounts.isEmpty ? nil : model.blockedCounts.values.reduce(0, +)
                )).foregroundStyle(.secondary),
                systemImage: "hand.raised.fill", tint: .blue
            )
            PrivacySettingsSections()
        }
        .settingsPane()
    }
}

/// A Matrix account's devices and chat backup, in its details: what keeps encrypted messages
/// readable, and where it's signed in.
struct MacAccountSecurity: View {
    let accountID: AccountId
    let showsDevices: Bool
    let showsBackup: Bool

    @Environment(AppModel.self) private var model
    @State private var showingBackup = false
    @State private var resetting = false
    @State private var backupKeyUnsaved = false

    var body: some View {
        let backup = model.encryption[accountID]?.backup
        if showsDevices {
            DevicesSections(showsHero: false, openChatBackup: { showingBackup = true }, resetEncryption: { resetting = true })
        }
        if showsBackup {
            Section {
                SettingsDetailRow(
                    title: Text("Chat Backup"),
                    detail: (backup == .off || backup == .needsKey ? SettingsCopy.Tone.warning : .secondary)
                        .apply(to: Text(SettingsCopy.backupHero(backup))),
                    systemImage: "lock.icloud.fill",
                    tint: .teal
                ) {
                    Button(backup == .off ? "Turn On…" : backup == .needsKey ? "Unlock…" : "Manage…") {
                        showingBackup = true
                    }
                }
            }
            .sheet(isPresented: $resetting) { ResetEncryptionView().environment(\.accountID, accountID) }
            .sheet(isPresented: $showingBackup) {
                // The form's hero names it, so no header.
                VStack(spacing: 0) {
                    ChatBackupView()
                        .onPreferenceChange(UnsavedRecoveryKey.self) { backupKeyUnsaved = $0 }
                        .macSheetForm()
                    MacSheetBar(followsForm: true) {
                        EmptyView()
                    } actions: {
                        // A new recovery key can't be closed away before it's saved.
                        // Escape, not Return: Return belongs to the recovery key field.
                        Button("Done") { showingBackup = false }
                            .keyboardShortcut(.cancelAction)
                            .disabled(backupKeyUnsaved)
                    }
                }
                .environment(\.accountID, accountID)
                .macSheetSize(width: 500)
            }
        }
    }
}
