import XeniaCore
import SwiftUI
import UserNotifications

/// An account's hero: its photo, name, address and one line on how it stands.
struct AccountHero: View {
    let account: AccountInfo

    @Environment(AppModel.self) private var model

    var body: some View {
        let status = SettingsCopy.accountStatus(account, encryption: model.encryption[account.id])
        let name = account.displayName ?? account.displayTitle
        #if os(macOS)
        HStack(spacing: Theme.Spacing.m) {
            ProfilePhotoButton(account: account, size: 56)
            VStack(alignment: .leading, spacing: 2) {
                Text(name).font(.headline)
                if let address = account.address {
                    Text(address).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
                }
                StatusText(text: status.text, tone: status.tone).font(.callout)
            }
        }
        .padding(.vertical, Theme.Spacing.xs)
        #else
        VStack(spacing: Theme.Spacing.s) {
            ProfilePhotoButton(account: account, size: 88)
                .padding(.bottom, Theme.Spacing.xs)
            Text(name)
                .font(.title2.bold())
                .multilineTextAlignment(.center)
            if let address = account.address {
                Text(address)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }
            StatusText(text: status.text, tone: status.tone)
                .font(.subheadline)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .listRowBackground(Color.clear)
        #endif
    }
}

struct StatusText: View {
    let text: String
    let tone: SettingsCopy.Tone

    var body: some View {
        tone.apply(to: Text(text))
            .contentTransition(.opacity)
            .animation(Theme.Motion.contentFade, value: text)
    }
}

/// Your name on an account's network, edited in place.
struct DisplayNameRow: View {
    let account: AccountInfo

    @Environment(AppModel.self) private var model
    @State private var name = ""
    @State private var saving = false
    @State private var error: String?
    @FocusState private var focused: Bool

    var body: some View {
        LabeledContent("Your Name") {
            HStack {
                TextField("Your Name", text: $name, prompt: Text("Your Name"))
                    .labelsHidden()
                    .multilineTextAlignment(.trailing)
                    .focused($focused)
                    .onSubmit(save)
                    .submitLabel(.done)
                if saving { ProgressView().controlSize(.small) }
            }
        }
        .onAppear { name = account.displayName ?? "" }
        .onChange(of: focused) { _, isFocused in if !isFocused { save() } }
        .errorAlert("Couldn’t Change Your Name", message: $error)
    }

    private func save() {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        guard !trimmed.isEmpty, trimmed != account.displayName, !saving else { return }
        saving = true
        let id = account.id
        Task {
            defer { saving = false }
            do { try await model.messenger.setDisplayName(accountId: id, name: trimmed) } catch { self.error = Copy.error(error) }
        }
    }
}

/// Notifications: whether Xenia may notify, then how.
struct NotificationSettingsSections: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var scenePhase
    private var permission: SettingsCopy.Permission { model.notificationPermission ?? .allowed }

    var body: some View {
        @Bindable var preferences = model.preferences
        let status = SettingsCopy.notificationsHero(permission, roomsNotifyForAll: preferences.roomsNotifyForAll)
        SettingsHero(Text("Notifications"), subtitle: status.tone.apply(to: Text(status.text)),
                     systemImage: "bell.badge.fill", tint: .red) {
            #if os(macOS)
            permissionButton
            #endif
        }
        .task(id: scenePhase) { await refresh() }
        #if os(iOS)
        if permission != .allowed {
            Section {
                permissionButton
            } footer: {
                if permission == .denied {
                    Text("Turn on Allow Notifications for Xenia.")
                }
            }
        }
        #endif
        #if os(macOS)
        OpenAtLoginSection()
        #else
        if permission == .allowed, let problem = model.push.problem {
            Section {
                Label {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Only While Xenia Is Open")
                        Text(SettingsCopy.pushProblem(problem))
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                } icon: {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                }
                Button("Try Again") { model.push.register() }
            }
        }
        #endif
        if permission == .allowed {
            #if os(macOS)
            Section {
                SettingsDetailRow(title: Text("Show Previews"), detail: Text(SettingsCopy.previewsFooter(preferences.showPreviews))) {
                    Toggle("Show Previews", isOn: $preferences.showPreviews).toggleStyle(.switch).labelsHidden()
                }
                SettingsDetailRow(title: Text("Sounds"), detail: Text(SettingsCopy.soundsFooter(preferences.sounds))) {
                    Toggle("Sounds", isOn: $preferences.sounds).toggleStyle(.switch).labelsHidden()
                }
            }
            #else
            Section {
                Toggle("Show Previews", isOn: $preferences.showPreviews)
                Toggle("Sounds", isOn: $preferences.sounds)
            } footer: {
                Text(SettingsCopy.previewsFooter(preferences.showPreviews))
            }
            #endif
            SettingsToggleSection(
                title: "Time-Sensitive Mentions",
                detail: SettingsCopy.timeSensitiveFooter(preferences.mentionsTimeSensitive),
                isOn: $preferences.mentionsTimeSensitive
            )
            Section {
                #if os(macOS)
                SettingsDetailRow(title: Text("Rooms Notify For"), detail: Text(SettingsCopy.roomsFooter(allMessages: preferences.roomsNotifyForAll))) {
                    RoomsNotifyPicker(selection: $preferences.roomsNotifyForAll)
                        .pickerStyle(.menu)
                        .labelsHidden()
                        .fixedSize()
                }
                #else
                RoomsNotifyPicker(selection: $preferences.roomsNotifyForAll)
                #endif
            } footer: {
                #if os(iOS)
                Text(SettingsCopy.roomsFooter(allMessages: preferences.roomsNotifyForAll))
                #endif
            }
        }
    }

    @ViewBuilder
    private var permissionButton: some View {
        switch permission {
        case .notAsked:
            Button("Turn On Notifications…") {
                Task {
                    await model.notifier.requestAuthorizationIfNeeded()
                    await refresh()
                }
            }
        case .denied:
            Button("Open \(SettingsCopy.systemSettingsName)…", action: openSystemSettings)
        case .allowed:
            EmptyView()
        }
    }

    private func refresh() async {
        await model.refreshNotificationPermission()
    }

    private func openSystemSettings() {
        #if os(iOS)
        if let url = URL(string: UIApplication.openNotificationSettingsURLString) { openURL(url) }
        #else
        if let url = URL(string: "x-apple.systempreferences:com.apple.Notifications-Settings.extension") { openURL(url) }
        #endif
    }
}

/// Read receipts, typing and blocked people.
struct PrivacySettingsSections: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        @Bindable var preferences = model.preferences
        SettingsToggleSection(
            title: "Send Read Receipts",
            detail: SettingsCopy.readReceiptsFooter(preferences.sendReadReceipts),
            isOn: $preferences.sendReadReceipts
        )
        SettingsToggleSection(
            title: "Share Typing Status",
            detail: SettingsCopy.typingFooter(preferences.sendTypingNotifications),
            isOn: $preferences.sendTypingNotifications
        )
        SettingsToggleSection(
            title: "Show Link Previews",
            detail: SettingsCopy.linkPreviewsFooter(preferences.linkPreviews),
            isOn: $preferences.linkPreviews
        )
        if preferences.linkPreviews {
            SettingsToggleSection(
                title: "Previews in Encrypted Conversations",
                detail: SettingsCopy.encryptedLinkPreviewsFooter(preferences.linkPreviewsEncrypted),
                isOn: $preferences.linkPreviewsEncrypted
            )
        }
        #if os(iOS)
        AppLockSection()
        #endif
    }
}

/// How conversations read.
struct ConversationSettingsSections: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        @Bindable var preferences = model.preferences
        SettingsToggleSection(
            title: "Show Joins and Leaves",
            detail: SettingsCopy.membershipFooter(preferences.showMembershipChanges),
            isOn: $preferences.showMembershipChanges,
            header: Self.togglesHeader
        )
        SettingsToggleSection(
            title: "Color-Code People",
            detail: SettingsCopy.colorCodeFooter(preferences.colorCodePeople),
            isOn: $preferences.colorCodePeople
        )
        SettingsToggleSection(
            title: "Sync Drafts with iCloud",
            detail: SettingsCopy.syncDraftsFooter(preferences.syncDrafts),
            isOn: $preferences.syncDrafts
        )
    }
}

extension ConversationSettingsSections {
    /// On iPhone the page is already called Conversations; on the Mac these share General.
    private static var togglesHeader: LocalizedStringKey? {
        #if os(macOS)
        "Conversations"
        #else
        nil
        #endif
    }
}

private struct RoomsNotifyPicker: View {
    @Binding var selection: Bool
    @State private var picks = 0

    var body: some View {
        Picker("Rooms Notify For", selection: $selection.picked(counting: $picks)) {
            Text("All Messages").tag(true)
            Text("Mentions Only").tag(false)
        }
        .sensoryFeedback(.selection, trigger: picks)
    }
}

private extension Binding where Value: Equatable {
    /// The same binding, counting each choice made through it. A haptic watching the count
    /// answers the person, never a preference arriving from iCloud.
    func picked(counting picks: Binding<Int>) -> Binding<Value> {
        Binding(get: { wrappedValue }, set: { new in
            if new != wrappedValue { picks.wrappedValue += 1 }
            wrappedValue = new
        })
    }
}

/// An account's server and this device's ID on it.
struct AccountAboutSection: View {
    let account: AccountInfo

    var body: some View {
        if account.server != nil || account.deviceId != nil {
            Section("About") {
                LabeledContent(AccountsCopy.account, value: AccountsCopy.networkName(account.network))
                if let server = account.server {
                    LabeledContent(AccountsCopy.server) {
                        Text(SignInModel.display(server)).textSelection(.enabled)
                    }
                }
                if let deviceID = account.deviceId {
                    LabeledContent("Device ID") {
                        Text(deviceID).font(.body.monospaced()).textSelection(.enabled)
                    }
                }
            }
        }
    }
}

/// Xenia's version.
struct AboutSection: View {
    var body: some View {
        Section("About") {
            LabeledContent("Version", value: version)
        }
    }

    private var version: String {
        let short = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "1.0"
        let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "1"
        return "\(short) (\(build))"
    }
}

/// Remove Account, with what it costs said first. It signs the account out on its server and
/// takes it, its stores and its files off this device; other accounts stay.
struct RemoveAccountSection: View {
    let account: AccountInfo
    /// After it's gone (a settings page closes itself).
    var removed: () -> Void = {}

    @Environment(AppModel.self) private var model
    @State private var confirming = false
    @State private var removing = false
    @State private var error: String?

    var body: some View {
        Section {
            #if os(macOS)
            // The Mac puts the account's action at the trailing edge, as System Settings does.
            SettingsDetailRow(
                title: Text(AccountsCopy.removeAccount),
                detail: Text(AccountsCopy.removeMessage)
            ) {
                HStack(spacing: Theme.Spacing.s) {
                    if removing { ProgressView().controlSize(.small) }
                    Button(AccountsCopy.remove + "…") { confirming = true }
                        .disabled(removing)
                }
            }
            #else
            Button(role: .destructive) {
                confirming = true
            } label: {
                HStack {
                    Text(AccountsCopy.removeAccount).foregroundStyle(.red)
                    if removing {
                        Spacer()
                        ProgressView().controlSize(.small)
                    }
                }
            }
            .disabled(removing)
            #endif
        }
        .confirmationDialog(AccountsCopy.removeTitle(account.displayTitle), isPresented: $confirming, titleVisibility: .visible) {
            Button(AccountsCopy.remove, role: .destructive, action: remove)
        } message: {
            Text(SettingsCopy.removeWarning(account, backup: model.encryption[account.id]?.backup))
        }
        .errorAlert("Couldn’t Remove the Account", message: $error)
    }

    private func remove() {
        removing = true
        let id = account.id
        Task {
            defer { removing = false }
            do {
                try await model.removeAccount(id)
                removed()
            } catch {
                self.error = Copy.error(error)
            }
        }
    }
}

/// A Matrix account in iCloud Keychain, so your other devices sign in to it by themselves.
struct CloudSection: View {
    let account: AccountInfo

    @Environment(AppModel.self) private var model
    @State private var askingPassword = false
    @State private var password = ""
    @State private var checking = false
    @State private var problem: String?
    @State private var problemIsPassword = false
    @State private var turnedOn = 0

    private var isInCloud: Bool {
        account.address.map { model.cloudAddresses.contains($0) } ?? false
    }

    var body: some View {
        let isOn = Binding(
            get: { isInCloud },
            set: { on in
                if on { askingPassword = true } else { model.forgetCloudAccount(account.id) }
            }
        )
        Section {
            #if os(macOS)
            SettingsDetailRow(
                title: Text("Sign In on Your Other Devices"),
                detail: Text(SettingsCopy.cloudSignInFooter(isInCloud)),
                systemImage: "icloud.fill",
                tint: .blue
            ) {
                Toggle("Sign In on Your Other Devices", isOn: isOn)
                    .toggleStyle(.switch)
                    .labelsHidden()
                    .disabled(checking)
            }
            #else
            Toggle(isOn: isOn) {
                Label {
                    Text("Sign In on Your Other Devices")
                } icon: {
                    SettingsIconTile(systemImage: "icloud.fill", color: .blue)
                }
            }
            .disabled(checking)
            #endif
        } header: {
            Text("iCloud")
        } footer: {
            #if os(iOS)
            Text(SettingsCopy.cloudSignInFooter(isInCloud))
            #endif
        }
        .alert("Sign In on Your Other Devices", isPresented: $askingPassword) {
            SecureField("Password", text: $password)
            Button("Cancel", role: .cancel) { password = "" }
            Button("Turn On") { turnOn() }
        } message: {
            Text("Your password is saved in iCloud Keychain so your other devices can sign in.")
        }
        .errorAlert(problemIsPassword ? "Incorrect Password" : "Couldn’t Turn On Signing In", message: $problem)
        .sensoryFeedback(.success, trigger: turnedOn)
    }

    /// Checks the password with the server first: a typo kept in iCloud would leave every new
    /// device failing to sign in, with the toggle saying all is well.
    private func turnOn() {
        let typed = password
        password = ""
        guard !typed.isEmpty, let matrix = model.matrix(account.id) else { return }
        checking = true
        Task {
            defer { checking = false }
            do {
                try await matrix.checkPassword(password: typed)
                model.rememberAccount(account, password: typed, turningOn: true)
                if isInCloud {
                    turnedOn += 1
                } else {
                    problemIsPassword = false
                    problem = String(localized: "Turn on iCloud Keychain in \(SettingsCopy.systemSettingsName), then try again.")
                }
            } catch XeniaError.InvalidCredentials {
                problemIsPassword = true
                problem = String(localized: "Try again with your account password.")
            } catch {
                problemIsPassword = false
                problem = Copy.error(error)
            }
        }
    }
}
