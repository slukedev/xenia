import XeniaCore
import SwiftUI

/// A result picked from the list: a conversation, or a message in one.
enum SearchPick: Hashable {
    case conversation(ConversationRef)
    case message(ConversationRef, eventID: String)

    var ref: ConversationRef {
        switch self {
        case .conversation(let ref), .message(let ref, _): ref
        }
    }

    var eventID: String? {
        if case .message(_, let eventID) = self { eventID } else { nil }
    }

    /// What Return opens with nothing chosen: the best named match, else the best message.
    @MainActor
    static func first(in search: SearchModel) -> SearchPick? {
        if let room = search.conversations.first { return .conversation(room.ref) }
        return search.messages.first.map { .message($0.ref, eventID: $0.eventId) }
    }
}

/// Results grouped by kind: Conversations, People, Public Rooms, Messages. On the Mac they're
/// chosen as a list's rows are, by click or arrow keys; on iPhone each is a button.
struct SearchResultsList: View {
    let search: SearchModel
    /// The Mac's chosen result, opened as it changes.
    var selection: Binding<SearchPick?>?
    /// Opens a conversation (and, for a message, at that message).
    let open: (ConversationRef, String?) -> Void

    @Environment(AppModel.self) private var model
    @State private var starter = ConversationStarter()
    @State private var noSelection: SearchPick?

    var body: some View {
        List(selection: selection ?? $noSelection) {
            if !search.conversations.isEmpty {
                Section("Conversations") {
                    ForEach(search.conversations.prefix(8), id: \.ref) { room in
                        pickable(.conversation(room.ref)) {
                            SearchRoomRow(room: room)
                        }
                    }
                }
            }
            if !search.people.isEmpty || search.isSearchingPeople {
                Section {
                    ForEach(search.people.prefix(8), id: \.self) { found in
                        Button { startChat(found) } label: {
                            PersonRow(person: found.person, isWorking: starter.pending == found.person.userId)
                                .environment(\.accountID, found.account)
                                .accountCaption(found.account)
                        }
                        .buttonStyle(.plain)
                    }
                } header: {
                    SectionHeaderWithProgress(title: "People", isLoading: search.isSearchingPeople && search.people.isEmpty)
                }
            }
            if !search.publicRooms.isEmpty || search.isSearchingPeople {
                Section {
                    ForEach(search.publicRooms.prefix(8), id: \.self) { found in
                        Button { join(found) } label: {
                            DirectoryRow(room: found.room, isJoining: starter.pending == found.room.id, avatarSize: 36)
                                .environment(\.accountID, found.account)
                                .accountCaption(found.account)
                        }
                        .buttonStyle(.plain)
                        .disabled(!found.room.canJoin)
                    }
                } header: {
                    SectionHeaderWithProgress(title: "Public Rooms", isLoading: search.isSearchingPeople && search.publicRooms.isEmpty)
                }
            }
            if !search.messages.isEmpty || search.isSearchingMessages || search.messagesFailed {
                Section {
                    ForEach(search.messages, id: \.self) { hit in
                        pickable(.message(hit.ref, eventID: hit.eventId)) {
                            MessageHitRow(hit: hit, room: model.conversation(hit.ref))
                                .environment(\.accountID, hit.accountId)
                        }
                        .onAppear {
                            if hit == search.messages.last {
                                Task { await search.loadMoreMessages() }
                            }
                        }
                    }
                    if search.messagesFailed {
                        Text("Message search isn’t available right now.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .selectionDisabled()
                    }
                } header: {
                    SectionHeaderWithProgress(
                        title: "Messages",
                        isLoading: search.showsMessageProgress,
                        count: search.messagesDone ? search.messages.count : nil
                    )
                } footer: {
                    if search.messagesDone, !search.messages.isEmpty {
                        Text(search.coverage.includesServer
                             ? "Includes messages on your server, and encrypted messages on this device."
                             : "Search covers messages this device has received, including encrypted ones.")
                    }
                }
            }
        }
        .environment(\.showsAccountBadges, model.hasSeveralAccounts)
        .scrollDismissesKeyboard(.immediately)
        .overlay {
            if search.isEmptyResult {
                ContentUnavailableView.search(text: search.trimmed)
            }
        }
        .onChange(of: selection?.wrappedValue) { _, pick in
            if let pick { open(pick.ref, pick.eventID) }
        }
        .errorAlert(starter.errorTitle, message: $starter.error)
    }

    /// A row the Mac's list selects (and so opens); a button where there's no selection.
    @ViewBuilder
    private func pickable(_ pick: SearchPick, @ViewBuilder label: () -> some View) -> some View {
        if selection != nil {
            label().tag(pick)
        } else {
            Button { open(pick.ref, pick.eventID) } label: { label() }
                .buttonStyle(.plain)
        }
    }

    private func startChat(_ found: FoundPerson) {
        starter.chat(with: found.person.userId, in: found.account, messenger: model.messenger) { open($0, nil) }
    }

    private func join(_ found: FoundRoom) {
        starter.join(found.room.id, in: found.account, messenger: model.messenger) { open($0, nil) }
    }
}

extension View {
    /// With several accounts, a result found in one says which.
    func accountCaption(_ account: AccountId) -> some View {
        modifier(AccountCaption(account: account))
    }
}

private struct AccountCaption: ViewModifier {
    let account: AccountId
    @Environment(AppModel.self) private var model

    func body(content: Content) -> some View {
        if model.hasSeveralAccounts, let info = model.account(account) {
            content.overlay(alignment: .bottomTrailing) {
                Label(info.displayTitle, systemImage: info.symbolName)
                    .labelStyle(.iconOnly)
                    .font(.caption2)
                    .foregroundStyle(info.tint)
                    .accessibilityLabel(Text(AccountsCopy.inAccount(info.displayTitle)))
            }
        } else {
            content
        }
    }
}

struct SectionHeaderWithProgress: View {
    let title: LocalizedStringKey
    let isLoading: Bool
    /// How many it found, once it's done looking.
    var count: Int?

    var body: some View {
        HStack(spacing: Theme.Spacing.s) {
            Text(title)
            if isLoading {
                ProgressView().controlSize(.mini)
            }
            if let count {
                Spacer(minLength: 0)
                Text(count, format: .number)
                    .monospacedDigit()
                    .accessibilityLabel(Text(SearchCopy.found(count)))
            }
        }
    }
}

struct SearchRoomRow: View {
    let room: ConversationSummary
    var avatarSize: CGFloat = 36

    var body: some View {
        HStack(spacing: Theme.Spacing.m) {
            ConversationAvatar(room: room, size: avatarSize)
            VStack(alignment: .leading, spacing: 1) {
                Text(room.name).lineLimit(1)
                Text(room.scope == .chats ? "Chat" : (room.alias ?? String(localized: "Room")))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
        }
        .contentShape(.rect)
    }
}

struct PersonRow: View {
    let person: Person
    var isWorking = false
    var isSelected = false
    /// Picking several: an empty circle shows each row can be chosen.
    var isSelectable = false

    var body: some View {
        HStack(spacing: Theme.Spacing.m) {
            AvatarView(name: person.name, seed: person.userId, url: person.avatarUrl, size: 36)
            VStack(alignment: .leading, spacing: 1) {
                Text(person.name).lineLimit(1)
                Text(person.userId)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 0)
            if isWorking {
                ProgressView().controlSize(.small)
            } else if isSelected {
                Image(systemName: "checkmark.circle.fill")
                    .foregroundStyle(.tint)
                    .font(.title3)
                    .transition(.scale(scale: 0.5).combined(with: .opacity))
            } else if isSelectable {
                Image(systemName: "circle")
                    .foregroundStyle(.tertiary)
                    .font(.title3)
            }
        }
        .contentShape(.rect)
        .animation(Theme.Motion.flip, value: isSelected)
    }
}

extension Person {
    var name: String {
        if let displayName, !displayName.trimmingCharacters(in: .whitespaces).isEmpty { return displayName }
        return userId
    }
}

/// A message that matched, as Mail and Messages list them: the conversation it's in, when, and
/// a few words around the match with the matching ones in bold.
struct MessageHitRow: View {
    let hit: MessageHit
    let room: ConversationSummary?
    var avatarSize: CGFloat = 36

    var body: some View {
        HStack(alignment: .top, spacing: Theme.Spacing.m) {
            avatar
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .firstTextBaseline, spacing: Theme.Spacing.s) {
                    Text(room?.name ?? hit.senderName)
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(1)
                    Spacer(minLength: Theme.Spacing.s)
                    Text(TimeFormat.list(hit.timestampMs))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                        .layoutPriority(1)
                }
                HStack(alignment: .firstTextBaseline, spacing: 4) {
                    if let kind = hit.body.kind {
                        Image(systemName: kind.systemImage)
                            .imageScale(.small)
                            .foregroundStyle(.secondary)
                            .accessibilityHidden(true)
                    }
                    Text(HitText.line(hit, sender: sender))
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
            }
        }
        .padding(.vertical, 2)
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private var avatar: some View {
        if let room {
            ConversationAvatar(room: room, size: avatarSize)
        } else {
            AvatarView(name: hit.senderName, seed: hit.senderId, url: hit.senderAvatarUrl, size: avatarSize)
        }
    }

    /// Who said it, unless the conversation's name already does: the other person in a chat.
    private var sender: String? {
        if hit.isOwn { return SearchCopy.you }
        if room?.isDm == true { return nil }
        return firstName(name: hit.senderName)
    }
}

/// A result's words as shown: the snippet the core cut around the match, its matches strongly
/// emphasized, after who said it.
enum HitText {
    static func line(_ hit: MessageHit, sender: String?) -> AttributedString {
        var out = AttributedString()
        if let sender {
            out.append(AttributedString(SearchCopy.saidBy(sender)))
        }
        if hit.snippet.isEmpty {
            out.append(AttributedString(Copy.preview(of: hit.body)))
            return out
        }
        out.append(marked(hit.snippet))
        return out
    }

    static func marked(_ marks: [TextMark]) -> AttributedString {
        var out = AttributedString()
        for mark in marks {
            var piece = AttributedString(mark.text)
            if mark.isMatch {
                piece.inlinePresentationIntent = .stronglyEmphasized
                piece.foregroundColor = .primary
            }
            out.append(piece)
        }
        return out
    }
}

extension MessageHit {
    var ref: ConversationRef { ConversationRef(accountId: accountId, id: roomId) }
}

#if DEBUG
#Preview("Message Results") {
    let coffee = PreviewData.room("Coffee Chat", direct: false)
    let maya = PreviewData.room("Maya Okafor")
    let now = Int64(Date.now.timeIntervalSince1970 * 1000)
    func hit(_ id: String, _ marks: [TextMark], own: Bool = false, sender: String = "Jordan Blake", minutesAgo: Int64) -> MessageHit {
        let text = marks.map(\.text).joined()
        return MessageHit(
            accountId: "preview", roomId: coffee.id, eventId: id, senderId: "@jordan:localhost", senderName: sender,
            senderAvatarUrl: nil, isOwn: own, body: .text(text: text), text: text, timestampMs: now - minutesAgo * 60_000,
            score: 1_000, snippet: marks
        )
    }
    let phrase = [TextMark(text: "I switched to a finer grind", isMatch: true), TextMark(text: " and it made a huge difference (#400)", isMatch: false)]
    return List {
        Section {
            MessageHitRow(hit: hit("$1", phrase, own: true, minutesAgo: 3), room: coffee)
            MessageHitRow(hit: hit("$2", [
                TextMark(text: "…so ", isMatch: false), TextMark(text: "I switched to a finer grind", isMatch: true),
                TextMark(text: " last week, try it", isMatch: false),
            ], minutesAgo: 90), room: coffee)
            MessageHitRow(hit: hit("$3", [
                TextMark(text: "Finer", isMatch: true), TextMark(text: " beans, coarser ", isMatch: false),
                TextMark(text: "grind", isMatch: true),
            ], sender: "Maya Okafor", minutesAgo: 60 * 30), room: maya)
        } header: {
            SectionHeaderWithProgress(title: "Messages", isLoading: false, count: 3)
        }
    }
    .frame(width: 320, height: 360)
    .environment(AppModel())
}
#endif
