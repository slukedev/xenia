import XeniaCore
import SwiftUI

/// All, Unread or Pinned; chats, rooms or both; and Mark All as Read for the accounts the list
/// shows.
struct FilterMenu: View {
    let source: ListSource

    @Environment(AppModel.self) private var model

    var body: some View {
        let query = model.query
        let unread = model.list(source).list.unread.total
        Menu {
            Picker(AccountsCopy.filter, selection: Binding(get: { query.filter }, set: { model.setQuery(filter: $0) })) {
                ForEach([ListFilter.all, .unread, .pinned], id: \.self) { filter in
                    Label(AccountsCopy.filterName(filter), systemImage: Self.symbol(filter)).tag(filter)
                }
            }
            .pickerStyle(.inline)
            Picker(AccountsCopy.chatsAndRooms, selection: Binding(get: { query.kind }, set: { model.setQuery(kind: .some($0)) })) {
                Label(AccountsCopy.chatsAndRooms, systemImage: "tray.2").tag(Scope?.none)
                Label(AccountsCopy.chats, systemImage: Self.symbol(.chats)).tag(Scope?.some(.chats))
                Label(AccountsCopy.rooms, systemImage: Self.symbol(.rooms)).tag(Scope?.some(.rooms))
            }
            .pickerStyle(.inline)
            Section {
                Button(AccountsCopy.markAllRead, systemImage: "checkmark.message") {
                    RoomActions(model: model).markAllRead(model.accounts(in: source).map(\.id), kind: query.kind)
                }
                .disabled(unread == 0)
            }
        } label: {
            Label(AccountsCopy.filter, systemImage: query.isPlain ? "line.3.horizontal.decrease" : "line.3.horizontal.decrease.circle.fill")
                .contentTransition(.symbolEffect(.replace))
        }
    }

    static func symbol(_ filter: ListFilter) -> String {
        switch filter {
        case .all: "tray"
        case .unread: "message.badge"
        case .pinned: "pin"
        case .archived: "archivebox"
        }
    }

    static func symbol(_ kind: Scope) -> String {
        switch kind {
        case .chats: "bubble.left.and.bubble.right"
        case .rooms: "number"
        }
    }
}
