import XeniaCore
import SwiftUI

/// What an empty list says: nothing yet, nothing matching the filter, an empty category or an
/// account that needs signing in. It lives in place of the rows and offers the next step.
struct ListPlaceholder: View {
    let source: ListSource
    let isEmpty: Bool
    var isArchive = false

    @Environment(AppModel.self) private var model

    var body: some View {
        ZStack {
            if isEmpty {
                content
                    .transition(.opacity)
            }
        }
        // Fades as the last row leaves or the first arrives, rather than cutting.
        .animation(Theme.Motion.contentFade, value: isEmpty)
    }

    @ViewBuilder
    private var content: some View {
        let query = model.query
        let accounts = model.accounts(in: source)
        if isArchive {
            ContentUnavailableView {
                Label("No Archived Conversations", systemImage: "archivebox")
            } description: {
                Text("Archive a conversation to keep it out of your list without leaving it.")
            }
        } else if case .category(let id) = source, accounts.isEmpty {
            let name = model.category(id)?.name ?? AccountsCopy.category
            ContentUnavailableView {
                Label(OrganizeCopy.emptyCategoryTitle(name), systemImage: model.category(id)?.symbolName ?? "square.grid.2x2")
            } actions: {
                Button(OrganizeCopy.chooseAccounts) { model.navigation.sheet = .settings }
            }
        } else if !accounts.isEmpty, accounts.allSatisfy(\.needsSignIn) {
            // The banner above says what to do.
            EmptyView()
        } else if query.filter != .all || query.kind != nil {
            ContentUnavailableView {
                Label(OrganizeCopy.emptyFilterTitle(query), systemImage: query.filter == .unread ? "checkmark.message" : "line.3.horizontal.decrease")
            } description: {
                if query.filter == .unread { Text("You’re all caught up.") }
            } actions: {
                Button(AccountsCopy.clearFilter) { model.setQuery(filter: .all, kind: .some(nil)) }
            }
        } else {
            ContentUnavailableView {
                Label("No Conversations Yet", systemImage: "bubble.left.and.bubble.right")
            } actions: {
                if !model.accounts(where: \.directChats).isEmpty {
                    Button("Start a Chat") { model.navigation.sheet = .newMessage(source.accountID) }
                        .buttonStyle(.borderedProminent)
                }
                if !model.accounts(where: \.publicDirectory).isEmpty {
                    Button("Browse Rooms") { model.navigation.sheet = .browseRooms(source.accountID) }
                }
            }
        }
    }
}
