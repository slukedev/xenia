import XeniaCore
import SwiftUI

/// Details: who or what this is, how it notifies, the people in it, and leaving.
struct ConversationInfoView: View {
    let ref: ConversationRef
    var openThreads: () -> Void = {}
    /// Opens search within this conversation.
    var openSearch: () -> Void = {}
    /// Lists my mentions here, when the conversation's own Mentions button is turned off.
    var openMentions: () -> Void = {}

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var members: [Member] = []
    @State private var loadingMembers = true
    @State private var leaving: ConversationSummary?
    @State private var showingAllMembers = false
    @State private var addingPeople = false
    @State private var trust: PersonTrust?
    @State private var isBlocked = false
    @State private var confirmingBlock = false
    @State private var renaming = false
    @State private var newName = ""
    @State private var error: String?

    var body: some View {
        if let room = model.conversation(ref) {
            content(room)
        } else {
            ContentUnavailableView("Conversation Unavailable", systemImage: "bubble.left.and.exclamationmark.bubble.right")
        }
    }

    private func content(_ room: ConversationSummary) -> some View {
        let actions = RoomActions(model: model)
        let account = model.account(ref.accountId)
        let can = account?.capabilities
        let encryption = model.encryptionState(ref) ?? room.encryption
        let shownMembers = showingAllMembers ? members : Array(members.prefix(8))
        return Form {
            Section {
                VStack(spacing: Theme.Spacing.s) {
                    AvatarView(name: room.name, seed: room.avatarSeed, url: room.avatarUrl, size: Theme.Metrics.detailAvatar, isRoom: room.isRoom, account: ref.accountId)
                    Text(room.name)
                        .font(.title2.bold())
                        .multilineTextAlignment(.center)
                    Text(subtitle(room))
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .textSelection(.enabled)
                    QuickActions(room: room, search: openSearch, threads: openThreads, mentions: openMentions)
                        .padding(.top, Theme.Spacing.s)
                }
                .frame(maxWidth: .infinity)
                .listRowBackground(Color.clear)
                #if os(macOS)
                .listRowInsets(EdgeInsets(top: 0, leading: 0, bottom: 0, trailing: 0))
                #endif
            }

            if let topic = room.topic, !room.isDm {
                Section("Topic") {
                    Text(topic).textSelection(.enabled)
                }
            }

            if can?.groupSettings == true, !room.isInvite, !room.isDm || room.renamesOnlyForMe {
                Section {
                    Button {
                        newName = room.name
                        renaming = true
                    } label: {
                        Label(Copy.renameEllipsis, systemImage: "pencil")
                    }
                } footer: {
                    if room.renamesOnlyForMe { Text(Copy.renamesOnlyForYou) }
                }
                .infoRowButtons()
            }

            if can?.notificationModes == true {
                Section {
                    Picker(selection: Binding(get: { actions.notificationMode(room) }, set: { actions.setMode(room, $0) })) {
                        Text("All Messages").tag(NotificationMode.allMessages)
                        Text("Mentions Only").tag(NotificationMode.mentionsOnly)
                        Text("Mute").tag(NotificationMode.mute)
                    } label: {
                        Label("Notifications", systemImage: model.shown(room).isMuted ? "bell.slash" : "bell")
                            .contentTransition(.symbolEffect(.replace))
                    }
                } footer: {
                    Text(notificationFooter(room, mode: actions.notificationMode(room)))
                }
            }

            if !room.isDm {
                Section {
                    if can?.invites == true {
                        Button {
                            #if os(macOS)
                            // A sheet belongs to the window, not to the Details popover.
                            dismiss()
                            model.navigation.sheet = .addPeople(ref)
                            #else
                            addingPeople = true
                            #endif
                        } label: {
                            Label("Add People…", systemImage: "person.badge.plus")
                        }
                    }
                    ForEach(shownMembers, id: \.userId) { member in
                        MemberRow(member: member)
                    }
                    if members.count > shownMembers.count {
                        Button("Show All \(members.count) Members") {
                            withAnimation(Theme.Motion.row) { showingAllMembers = true }
                        }
                    }
                    if loadingMembers {
                        ProgressView().frame(maxWidth: .infinity)
                    }
                } header: {
                    Text("^[\(room.memberCount) Member](inflect: true)")
                }
                .infoRowButtons()
            }

            Section {
                if case .encrypted(let method) = encryption {
                    LabeledContent {
                        Text(EncryptionCopy.protocolName(method))
                    } label: {
                        Label(AccountsCopy.encrypted, systemImage: "lock.fill")
                    }
                    .foregroundStyle(.secondary)
                    if room.isDm, let userID = room.dmUserId, let trust, trust != .unknown {
                        TrustRow(name: room.name, trust: trust) {
                            #if os(macOS)
                            dismiss()
                            #endif
                            model.verify(.person(userID: userID, name: firstName(name: room.name)), account: ref.accountId)
                        }
                    }
                } else {
                    Label(AccountsCopy.notEncrypted, systemImage: EncryptionLock.notEncryptedSymbol)
                        .foregroundStyle(.orange)
                }
                if let alias = room.alias {
                    LabeledContent("Address") {
                        Text(alias).textSelection(.enabled)
                    }
                }
                if model.hasSeveralAccounts, let account {
                    LabeledContent(AccountsCopy.sentFrom) {
                        Label(account.displayTitle, systemImage: account.symbolName)
                            .foregroundStyle(account.tint)
                    }
                }
            }
            .infoRowButtons()

            Section {
                if room.isDm, can?.blocking == true, let userID = room.dmUserId {
                    if isBlocked {
                        Button {
                            setBlocked(false, userID: userID)
                        } label: {
                            Label("Unblock \(firstName(name: room.name))", systemImage: "hand.raised.slash")
                        }
                    } else {
                        Button(role: .destructive) {
                            confirmingBlock = true
                        } label: {
                            Label("Block \(firstName(name: room.name))…", systemImage: "hand.raised")
                                .foregroundStyle(.red)
                        }
                        .confirmationDialog("Block \(room.name)?", isPresented: $confirmingBlock, titleVisibility: .visible) {
                            Button("Block", role: .destructive) { setBlocked(true, userID: userID) }
                        } message: {
                            Text("They won’t be able to message you or invite you, and they aren’t told. You can unblock them in Settings.")
                        }
                    }
                }
                Button(role: .destructive) {
                    leaving = room
                } label: {
                    Label(room.isDm ? "Delete Chat" : "Leave Room", systemImage: "rectangle.portrait.and.arrow.right")
                        .foregroundStyle(.red)
                }
            }
            .infoRowButtons()
        }
        .formStyle(.grouped)
        .environment(\.accountID, ref.accountId)
        .navigationTitle(room.isDm ? "Details" : "Room Details")
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        #endif
        .task(id: ref) {
            if room.isDm, let userID = room.dmUserId {
                if can?.blocking == true { isBlocked = await model.messenger.blockedUserIds(accountId: ref.accountId).contains(userID) }
                if room.isEncrypted, let matrix = model.matrix(ref.accountId) { trust = await matrix.personTrust(userId: userID) }
            }
            members = (try? await model.messenger.members(conversation: ref)) ?? []
            loadingMembers = false
        }
        .onChange(of: model.verification?.state) { _, state in
            // A verification with this person just finished: show it here.
            if case .done = state, room.isDm, let userID = room.dmUserId {
                if let matrix = model.matrix(ref.accountId) { Task { trust = await matrix.personTrust(userId: userID) } }
            }
        }
        .alert(Copy.renameTitle, isPresented: $renaming) {
            TextField(Copy.renamePlaceholder, text: $newName)
            Button("Cancel", role: .cancel) {}
            Button(Copy.rename) { rename(to: newName) }
        } message: {
            if room.renamesOnlyForMe { Text(Copy.renamesOnlyForYou) }
        }
        .errorAlert("Something Went Wrong", message: $error)
        .sheet(isPresented: $addingPeople, onDismiss: reloadMembers) {
            NewConversationView(mode: .invite(ref), account: ref.accountId)
        }
        .leaveConfirmation($leaving) { dismiss() }
    }

    private func setBlocked(_ blocked: Bool, userID: String) {
        Task {
            do {
                if blocked {
                    try await model.messenger.block(accountId: ref.accountId, userId: userID)
                } else {
                    try await model.messenger.unblock(accountId: ref.accountId, userId: userID)
                }
                withAnimation(Theme.Motion.row) { isBlocked = blocked }
                model.blockedCounts[ref.accountId] = nil
            } catch {
                self.error = Copy.error(error)
            }
        }
    }

    private func rename(to name: String) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != model.conversation(ref)?.name else { return }
        Task {
            do {
                try await model.messenger.setConversationName(conversation: ref, name: trimmed)
            } catch {
                self.error = Copy.error(error)
            }
        }
    }

    private func reloadMembers() {
        Task { members = (try? await model.messenger.members(conversation: ref)) ?? members }
    }

    private func subtitle(_ room: ConversationSummary) -> String {
        if room.isDm { return room.dmUserId ?? "" }
        var parts = [String(inflecting: "^[\(room.memberCount) member](inflect: true)")]
        if room.isPublic { parts.append(String(localized: "Public")) }
        return parts.joined(separator: " · ")
    }

    private func notificationFooter(_ room: ConversationSummary, mode: NotificationMode) -> String {
        switch mode {
        case .allMessages:
            String(localized: "You’re notified of every new message.")
        case .mentionsOnly where room.hasOwnNotificationMode:
            String(localized: "You’re notified only when someone mentions you.")
        case .mentionsOnly where room.isPublic:
            String(localized: "Public rooms notify you only when someone mentions you. Choose All Messages to hear about everything here.")
        case .mentionsOnly:
            String(localized: "Rooms notify you only when someone mentions you, as set in Settings. Choose All Messages to hear about everything here.")
        case .mute:
            String(localized: "You won’t be notified, even when someone mentions you.")
        }
    }
}

private struct MemberRow: View {
    let member: Member

    var body: some View {
        HStack(spacing: Theme.Spacing.m) {
            AvatarView(name: member.name, seed: member.userId, url: member.avatarUrl, size: Theme.Metrics.memberAvatar)
            VStack(alignment: .leading, spacing: 1) {
                Text(member.isYou ? String(localized: "\(member.name) (You)") : member.name)
                    .lineLimit(1)
                Text(member.userId)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 0)
            if member.isInvited {
                Text("Invited").font(.caption).foregroundStyle(.secondary)
            } else if member.isAdmin {
                Text("Admin").font(.caption).foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// Whether you've verified the person in a chat, with Verify when you haven't.
private struct TrustRow: View {
    let name: String
    let trust: PersonTrust
    let verify: () -> Void

    var body: some View {
        switch trust {
        case .verified:
            Label("You’ve verified \(name)", systemImage: "checkmark.seal.fill")
                .foregroundStyle(.secondary)
        case .changedSinceVerified:
            Button(action: verify) {
                Label("\(name)’s keys changed. Verify Again…", systemImage: "exclamationmark.shield.fill")
                    .foregroundStyle(.ink(.orange))
            }
        case .notVerified, .unknown:
            Button(action: verify) {
                Label("Verify \(name)…", systemImage: "checkmark.shield")
            }
        }
    }
}

/// The row of quick actions under a conversation's name, as Contacts and Messages set them:
/// Search, Threads, Mute and Pin (and Mentions, when its button is off), each a symbol over a word.
private struct QuickActions: View {
    let room: ConversationSummary
    let search: () -> Void
    let threads: () -> Void
    let mentions: () -> Void
    @Environment(AppModel.self) private var model

    var body: some View {
        let actions = RoomActions(model: model)
        let can = actions.can(room)
        let shown = model.shown(room)
        HStack(spacing: Theme.Spacing.s) {
            if can?.messageSearch == true {
                QuickActionButton(title: "Search", systemImage: "magnifyingglass", action: search)
            }
            if can?.threads == true {
                QuickActionButton(title: "Threads", systemImage: "bubble.left.and.text.bubble.right", action: threads)
            }
            // Here only when the conversation's own button is off, so it's always reachable.
            if can?.mentionsList == true, room.hasMentionsList, !model.preferences.showsMentionsButton {
                QuickActionButton(title: "Mentions", systemImage: "at", action: mentions)
            }
            if can?.notificationModes == true {
                QuickActionButton(
                    title: shown.isMuted ? "Unmute" : "Mute",
                    systemImage: shown.isMuted ? "bell.slash.fill" : "bell.fill",
                    isOn: shown.isMuted
                ) { actions.toggleMute(room) }
            }
            if can?.pins == true {
                QuickActionButton(
                    title: shown.isPinned ? "Unpin" : "Pin",
                    systemImage: shown.isPinned ? "pin.fill" : "pin",
                    isOn: shown.isPinned
                ) { actions.togglePinned(room) }
            }
        }
        .frame(maxWidth: 380)
    }
}

private struct QuickActionButton: View {
    let title: LocalizedStringKey
    let systemImage: String
    /// Set for a toggle (Mute, Pin); nil for a button that goes somewhere.
    var isOn: Bool?
    let action: () -> Void

    @State private var isHovering = false
    /// Counts taps, so the haptic answers the person and not a change synced from elsewhere.
    @State private var taps = 0

    var body: some View {
        Button {
            taps += 1
            action()
        } label: {
            VStack(spacing: 3) {
                Image(systemName: systemImage)
                    .font(.system(size: 17, weight: .medium))
                    .frame(height: 22)
                    .contentTransition(.symbolEffect(.replace))
                Text(title)
                    .font(.caption.weight(.medium))
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
            .foregroundStyle(isOn == true ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
            .frame(maxWidth: .infinity)
            .padding(.vertical, Theme.Spacing.s)
            .background(background, in: .rect(cornerRadius: 12, style: .continuous))
            .contentShape(.rect(cornerRadius: 10))
        }
        .buttonStyle(.plain)
        .onHover { isHovering = $0 }
        .animation(Theme.Motion.hover, value: isHovering)
        .animation(Theme.Motion.flip, value: isOn)
        .accessibilityAddTraits(isOn == true ? .isSelected : [])
        // A toggle is felt; Search and Threads just open, as Contacts' buttons do.
        .sensoryFeedback(trigger: taps) { _, _ in isOn == nil ? nil : .selection }
    }

    /// White cells on iPhone's grouped gray, as Contacts sets them; a quiet fill in the Mac's
    /// popover that deepens on hover.
    private var background: AnyShapeStyle {
        #if os(iOS)
        AnyShapeStyle(Color.groupedCell)
        #else
        isHovering ? AnyShapeStyle(.fill.secondary) : AnyShapeStyle(.fill.tertiary)
        #endif
    }
}

private extension View {
    /// Rows that act, drawn like rows (a symbol and words, full width), not as push buttons, in
    /// the Mac's Details popover. iPhone's Form already draws buttons as rows.
    @ViewBuilder
    func infoRowButtons() -> some View {
        #if os(macOS)
        buttonStyle(InfoRowButtonStyle())
        #else
        self
        #endif
    }
}

private struct InfoRowButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(.rect)
            .opacity(configuration.isPressed ? 0.6 : 1)
    }
}
