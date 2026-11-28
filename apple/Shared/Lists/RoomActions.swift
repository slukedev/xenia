import XeniaCore
import SwiftUI

/// What you can do to a conversation from outside it. The context menu, swipe actions, the Mac
/// menu bar and the info page all call these, so every door does the same thing.
///
/// Each shows its result at once (the dot goes, the bell is crossed out, the row leaves) and puts
/// it back if the server says no; the core's next list then takes over.
@MainActor
struct RoomActions {
    let model: AppModel

    /// What the conversation's account can do.
    func can(_ room: ConversationSummary) -> AccountCapabilities? {
        model.account(room.accountId)?.capabilities
    }

    func toggleRead(_ room: ConversationSummary) {
        let ref = room.ref
        let unread = !model.shown(room).isUnread
        let canMarkUnread = can(room)?.markedUnread ?? false
        guard !unread || canMarkUnread else { return }
        change(ref, PendingChange(isUnread: unread)) { messenger in
            if canMarkUnread {
                try await messenger.setMarkedUnread(conversation: ref, unread: unread)
            } else {
                try await messenger.markRead(conversation: ref)
            }
        }
        if !unread { model.notifier.clear(refs: [ref]) }
    }

    func togglePinned(_ room: ConversationSummary) {
        let ref = room.ref
        let pinned = !model.shown(room).isPinned
        change(ref, PendingChange(isPinned: pinned)) { messenger in
            try await messenger.setPinned(conversation: ref, pinned: pinned)
        }
    }

    /// Archived conversations stay archived as messages arrive; Unarchive brings one back.
    func toggleArchived(_ room: ConversationSummary) {
        let ref = room.ref
        let archived = !room.isArchived
        change(ref, PendingChange(isArchived: archived)) { messenger in
            try await messenger.setArchived(conversation: ref, archived: archived)
        }
    }

    /// Saves the pins' order after one was dragged to a new place. `failed` puts them back.
    func arrangePins(_ order: [ConversationRef], failed: @escaping @MainActor () -> Void) {
        let messenger = model.messenger
        model.run(for: nil) {
            try await messenger.arrangePins(order: order)
        } failed: {
            failed()
        }
    }

    /// How the conversation notifies this device: its own mode, or the defaults Settings describes.
    func notificationMode(_ room: ConversationSummary) -> NotificationMode {
        if let muted = model.pending[room.ref]?.isMuted { return muted ? .mute : .allMessages }
        return effectiveNotificationMode(room: room, roomsNotifyForAll: model.preferences.roomsNotifyForAll)
    }

    func setMode(_ room: ConversationSummary, _ mode: NotificationMode) {
        let ref = room.ref
        change(ref, PendingChange(isMuted: mode == .mute)) { messenger in
            try await messenger.setNotificationMode(conversation: ref, mode: mode)
        }
    }

    func toggleMute(_ room: ConversationSummary) {
        setMode(room, model.shown(room).isMuted ? .allMessages : .mute)
    }

    func leave(_ room: ConversationSummary) {
        let ref = room.ref
        // Every screen showing it goes back to before it.
        model.navigation.forget(ref)
        change(ref, PendingChange(isLeaving: true)) { messenger in
            try await messenger.leave(conversation: ref)
        }
    }

    /// Every account the list shows, or one kind of conversation in them.
    func markAllRead(_ accounts: [AccountId], kind: Scope?) {
        let messenger = model.messenger
        model.notifier.clear(accounts: Set(accounts))
        Task { await messenger.markAllRead(accounts: accounts, kind: kind) }
    }

    func acceptInvite(_ room: ConversationSummary) async throws {
        await model.gate.wait(for: room.accountId)
        try await model.messenger.acceptInvite(conversation: room.ref)
    }

    func declineInvite(_ room: ConversationSummary) async throws {
        await model.gate.wait(for: room.accountId)
        try await model.messenger.declineInvite(conversation: room.ref)
    }

    private func change(_ ref: ConversationRef, _ change: PendingChange, _ work: @escaping @MainActor (Messenger) async throws -> Void) {
        let messenger = model.messenger
        let model = model
        model.begin(change, for: ref)
        model.run(for: ref.accountId) {
            try await work(messenger)
            model.settle(ref)
        } failed: {
            model.revert(ref)
        }
    }
}

/// A change made to a conversation that the core hasn't confirmed yet, shown meanwhile.
struct PendingChange: Equatable {
    var isUnread: Bool?
    var isPinned: Bool?
    var isMuted: Bool?
    /// Archived or unarchived: it leaves the list it's in now.
    var isArchived: Bool?
    /// Left: it leaves every list.
    var isLeaving = false

    var isHidden: Bool { isArchived != nil || isLeaving }

    /// Already true of the conversation as the core last listed it.
    func isShown(in summary: ConversationSummary?) -> Bool {
        guard let summary else { return isLeaving }
        if isLeaving { return false }
        if let isUnread, summary.isUnread != isUnread { return false }
        if let isPinned, summary.isPinned != isPinned { return false }
        if let isMuted, summary.isMuted != isMuted { return false }
        if let isArchived, summary.isArchived != isArchived { return false }
        return true
    }
}

/// A conversation as drawn: the core's summary, with what's been done to it since.
struct ShownConversation {
    let isUnread: Bool
    let unreadKind: UnreadKind
    let isPinned: Bool
    let isMuted: Bool
}

extension AppModel {
    func shown(_ room: ConversationSummary) -> ShownConversation {
        guard let change = pending[room.ref] else {
            return ShownConversation(isUnread: room.isUnread, unreadKind: room.unreadKind, isPinned: room.isPinned, isMuted: room.isMuted)
        }
        let isUnread = change.isUnread ?? room.isUnread
        let kind: UnreadKind = isUnread ? (room.unreadKind == .none ? .unread : room.unreadKind) : .none
        return ShownConversation(
            isUnread: isUnread, unreadKind: kind, isPinned: change.isPinned ?? room.isPinned, isMuted: change.isMuted ?? room.isMuted
        )
    }

    /// The rows to draw: those archived, unarchived or left a moment ago leave the list they
    /// were in before the core's next list does.
    func visible(_ rows: [ConversationSummary], inArchive: Bool = false) -> [ConversationSummary] {
        guard pending.values.contains(where: \.isHidden) else { return rows }
        return rows.filter { row in
            guard let change = pending[row.ref] else { return true }
            if change.isLeaving { return false }
            return change.isArchived.map { $0 != !inArchive } ?? true
        }
    }
}

/// The context menu for a conversation.
struct RoomContextMenu: View {
    let room: ConversationSummary
    /// Asks before leaving (the list owns the confirmation dialog).
    let confirmLeave: (ConversationSummary) -> Void

    @Environment(AppModel.self) private var model

    var body: some View {
        let actions = RoomActions(model: model)
        let can = actions.can(room)
        let shown = model.shown(room)
        if room.isInvite {
            Button("Accept Invitation", systemImage: "checkmark") {
                Task {
                    do { try await actions.acceptInvite(room) } catch { model.presentError(Copy.error(error)) }
                }
            }
            Button("Decline Invitation", systemImage: "xmark", role: .destructive) {
                Task {
                    do { try await actions.declineInvite(room) } catch { model.presentError(Copy.error(error)) }
                }
            }
        } else {
            if shown.isUnread || can?.markedUnread == true {
                Button(shown.isUnread ? "Mark as Read" : "Mark as Unread",
                       systemImage: shown.isUnread ? "checkmark.message" : "message.badge") {
                    actions.toggleRead(room)
                }
            }
            // An archived pin waits out of sight until it's unarchived.
            if !room.isArchived, can?.pins == true {
                Button(shown.isPinned ? "Unpin" : "Pin",
                       systemImage: shown.isPinned ? "pin.slash" : "pin") {
                    actions.togglePinned(room)
                }
            }
            if can?.archive == true {
                Button(room.isArchived ? "Unarchive" : "Archive",
                       systemImage: room.isArchived ? "tray.and.arrow.up" : "archivebox") {
                    actions.toggleArchived(room)
                }
            }
            if can?.notificationModes == true {
                Menu {
                    NotificationModePicker(room: room)
                } label: {
                    Label("Notifications", systemImage: shown.isMuted ? "bell.slash" : "bell")
                }
            }
            Divider()
            Button(room.isDm ? "Delete Chat…" : "Leave…", systemImage: "rectangle.portrait.and.arrow.right", role: .destructive) {
                confirmLeave(room)
            }
        }
    }
}

extension View {
    /// Asks before leaving a room or deleting a chat, from the list, the menu bar or Details.
    /// `onLeave` runs after the room is left (Details closes itself).
    func leaveConfirmation(_ room: Binding<ConversationSummary?>, onLeave: @escaping () -> Void = {}) -> some View {
        modifier(LeaveConfirmation(room: room, onLeave: onLeave))
    }
}

private struct LeaveConfirmation: ViewModifier {
    @Binding var room: ConversationSummary?
    let onLeave: () -> Void

    @Environment(AppModel.self) private var model

    func body(content: Content) -> some View {
        content.confirmationDialog(
            title,
            isPresented: Binding(get: { room != nil }, set: { if !$0 { room = nil } }),
            titleVisibility: .visible,
            presenting: room
        ) { room in
            Button(room.isDm ? "Delete Chat" : "Leave", role: .destructive) {
                RoomActions(model: model).leave(room)
                onLeave()
            }
        } message: { room in
            Text(room.isDm
                 ? "You’ll leave the chat and it disappears from your list. \(room.name) keeps the messages sent so far."
                 : "You won’t get new messages from “\(room.name)”. To come back, you’ll need to be invited again unless it’s public.")
        }
    }

    private var title: Text {
        guard let room else { return Text(verbatim: "") }
        return room.isDm ? Text("Delete Chat with \(room.name)?") : Text("Leave “\(room.name)”?")
    }
}

/// All Messages, Mentions Only or Mute, as a checked list.
struct NotificationModePicker: View {
    let room: ConversationSummary

    @Environment(AppModel.self) private var model

    var body: some View {
        let actions = RoomActions(model: model)
        Picker("Notifications", selection: Binding(
            get: { actions.notificationMode(room) },
            set: { actions.setMode(room, $0) }
        )) {
            Label("All Messages", systemImage: "bell").tag(NotificationMode.allMessages)
            Label("Mentions Only", systemImage: "at").tag(NotificationMode.mentionsOnly)
            Label("Mute", systemImage: "bell.slash").tag(NotificationMode.mute)
        }
        .pickerStyle(.inline)
    }
}
