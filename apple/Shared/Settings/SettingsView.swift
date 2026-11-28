import XeniaCore
import SwiftUI

/// iPhone Settings: you, your accounts, then a page for each area, each row saying where it
/// stands before you open it. What only one account has (its devices, its chat backup) is on
/// that account's page.
struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                if let me = model.accounts.first {
                    Section { PersonHero(account: me) }
                }
                AccountsSection()
                Section {
                    NavigationLink {
                        OrganizePage()
                    } label: {
                        SettingsRowLabel(
                            title: "Organize", systemImage: "square.grid.2x2.fill", tint: .blue,
                            value: OrganizeCopy.value(model.organize)
                        )
                    }
                    NavigationLink {
                        NotificationsPage()
                    } label: {
                        SettingsRowLabel(
                            title: "Notifications", systemImage: "bell.badge.fill", tint: .red,
                            value: model.notificationPermission.map {
                                SettingsCopy.notificationsValue($0, roomsNotifyForAll: model.preferences.roomsNotifyForAll)
                            },
                            valueTone: model.notificationPermission == .denied ? .warning : .secondary
                        )
                    }
                    NavigationLink {
                        PrivacyPage()
                    } label: {
                        SettingsRowLabel(title: "Privacy", systemImage: "hand.raised.fill", tint: .blue, value: nil)
                    }
                    NavigationLink {
                        ConversationsPage()
                    } label: {
                        SettingsRowLabel(title: "Conversations", systemImage: "bubble.left.and.bubble.right.fill", tint: .green, value: nil)
                    }
                } footer: {
                    Text(SettingsCopy.cloudSettingsFooter(isAvailable: model.cloudPreferences != nil))
                }
                Section {
                    NavigationLink {
                        StoragePage()
                    } label: {
                        SettingsRowLabel(title: "Storage", systemImage: "internaldrive.fill", tint: .gray,
                                         value: model.storage.map { SettingsCopy.bytes($0.mediaBytes) })
                    }
                }
                AboutSection()
            }
            .navigationTitle("Settings")
            .inlineTitle()
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done", role: .close) { dismiss() }
                }
            }
            .task {
                // What the rows report, read once when Settings opens.
                await model.refreshNotificationPermission()
                await model.refreshStorage()
            }
        }
        // On the stack, not a page: the alerts open from any page in Settings.
        .deviceAlerts()
    }
}

/// You at the top of Settings: your photo and name as your first account has them.
private struct PersonHero: View {
    let account: AccountInfo

    var body: some View {
        VStack(spacing: Theme.Spacing.s) {
            AvatarView(name: account.displayName ?? account.displayTitle, seed: account.seed, url: account.avatarUrl, size: 76, account: account.id)
            Text(account.displayName ?? account.displayTitle)
                .font(.title2.bold())
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .listRowBackground(Color.clear)
        .accessibilityElement(children: .combine)
    }
}

private struct NotificationsPage: View {
    var body: some View {
        Form { NotificationSettingsSections() }
            #if os(iOS)
            .settingsPage("Notifications")
            #endif
    }
}

private struct PrivacyPage: View {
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
        #if os(iOS)
        .settingsPage("Privacy")
        #endif
    }
}

private struct ConversationsPage: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Form {
            SettingsHero(
                Text("Conversations"),
                subtitle: Text(SettingsCopy.conversationsHero(membership: model.preferences.showMembershipChanges)).foregroundStyle(.secondary),
                systemImage: "bubble.left.and.bubble.right.fill", tint: .green
            )
            ConversationSettingsSections()
        }
        #if os(iOS)
        .settingsPage("Conversations")
        #endif
    }
}

private struct StoragePage: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Form {
            SettingsHero(
                Text("Storage"),
                subtitle: Text(SettingsCopy.storageHero(model.storage?.mediaBytes)).foregroundStyle(.secondary),
                systemImage: "internaldrive.fill", tint: .gray
            )
            StorageSection()
        }
        #if os(iOS)
        .settingsPage("Storage")
        #endif
    }
}
