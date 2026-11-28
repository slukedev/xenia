import XeniaCore
import SwiftUI

enum SettingsPane: String {
    case general, accounts, organize, notifications, privacy
    static let storageKey = "xenia.settings.pane"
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
            Tab(AccountsCopy.accounts, systemImage: "at", value: .accounts) {
                AccountsPane()
            }
            Tab(AccountsCopy.organize, systemImage: "square.grid.2x2", value: .organize) {
                Form { OrganizeSections() }.settingsPane()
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
            StorageSection()
            AboutSection()
        }
        .settingsPane()
    }
}

/// Every account in a list, and the chosen one's details beside it.
private struct AccountsPane: View {
    @Environment(AppModel.self) private var model
    @State private var selection: AccountId?

    var body: some View {
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                List(selection: $selection) {
                    ForEach(model.accounts, id: \.id) { account in
                        AccountRow(account: account)
                            .tag(account.id)
                    }
                    .onMove { source, destination in
                        var ids = model.accounts.map(\.id)
                        ids.move(fromOffsets: source, toOffset: destination)
                        model.reorderAccounts(ids)
                    }
                }
                .listStyle(.inset)
                Divider()
                HStack(spacing: 0) {
                    Button {
                        model.navigation.sheet = .addAccount
                        model.showMainWindow()
                    } label: {
                        Image(systemName: "plus").frame(width: 24, height: 22)
                    }
                    .help(AccountsCopy.addAccount)
                    .accessibilityLabel(Text(AccountsCopy.addAccount))
                    Spacer()
                }
                .buttonStyle(.borderless)
                .padding(Theme.Spacing.xs)
            }
            .frame(width: 230)
            Divider()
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
        .frame(width: 720, height: 540)
        .deviceAlerts()
        .onAppear { if selection == nil { selection = model.accounts.first?.id } }
        .onChange(of: model.accounts.map(\.id)) { _, ids in
            if let selection, !ids.contains(selection) { self.selection = ids.first }
        }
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
                // A Mac sheet: the form's hero names it, so no title band; Done sits at the bottom.
                VStack(spacing: 0) {
                    ChatBackupView()
                        .onPreferenceChange(UnsavedRecoveryKey.self) { backupKeyUnsaved = $0 }
                    Divider()
                    HStack {
                        Spacer()
                        // A new recovery key can't be closed away before it's saved.
                        // Escape, not Return: Return belongs to the recovery key field.
                        Button("Done") { showingBackup = false }
                            .keyboardShortcut(.cancelAction)
                            .disabled(backupKeyUnsaved)
                    }
                    .padding(Theme.Spacing.l)
                }
                .environment(\.accountID, accountID)
                .frame(width: 480)
                .frame(minHeight: 520)
            }
        }
    }
}
