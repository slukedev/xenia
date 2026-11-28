import Foundation
import Observation
import XeniaCore
import SwiftUI

/// Matrix links (matrix.to and `matrix:`) open in Xenia, in a Matrix account: a person opens
/// your chat with them, a room or message opens there. With several Matrix accounts, the one
/// already in the room (or chatting with the person) opens it; otherwise Xenia asks which.
/// Anything that would start or join something new asks first.
@Observable
final class LinkRouter {
    enum Prompt: Identifiable {
        case message(userID: String, name: String, account: AccountId)
        case join(address: String, via: [String], eventID: String?, account: AccountId)

        var id: String {
            switch self {
            case .message(let userID, _, let account): account + userID
            case .join(let address, _, let eventID, let account): account + address + (eventID ?? "")
            }
        }
    }

    /// A link that more than one Matrix account could open, waiting for a choice.
    struct Choice: Identifiable {
        let link: MatrixLink
        let accounts: [AccountInfo]

        var id: String { accounts.map(\.id).joined() }
    }

    var prompt: Prompt?
    var choice: Choice?
    var error: String?
    private(set) var isWorking = false
    @ObservationIgnored weak var model: AppModel?

    /// For `openURL`: Matrix links are handled here, everything else goes to the system.
    func handle(_ url: URL) -> OpenURLAction.Result {
        guard let link = parseMatrixLink(url: url.absoluteString) else { return .systemAction }
        Task { await open(link) }
        return .handled
    }

    func open(_ link: MatrixLink) async {
        guard let model else { return }
        await model.gate.wait()
        let accounts = model.accounts(where: \.matrixLinks)
        guard !accounts.isEmpty else {
            error = String(localized: "Add a Matrix account to open Matrix links.")
            return
        }
        if accounts.count == 1 {
            await open(link, in: accounts[0].id)
            return
        }
        // The account already there opens it.
        if let account = await accountAlreadyIn(link, among: accounts) {
            await open(link, in: account)
        } else {
            ask(choice: Choice(link: link, accounts: accounts))
        }
    }

    private func accountAlreadyIn(_ link: MatrixLink, among accounts: [AccountInfo]) async -> AccountId? {
        guard let model else { return nil }
        switch link {
        case .user(let userID):
            let ids = Set(accounts.map(\.id))
            let chats = model.allConversations.filter { ids.contains($0.accountId) && $0.dmUserId == userID && !$0.isInvite }
            let found = Set(chats.map(\.accountId))
            return found.count == 1 ? found.first : nil
        case .room(let address, _), .message(let address, _, _):
            var found: [AccountId] = []
            for account in accounts {
                if (try? await model.matrix(account.id)?.joinedRoom(address: address)) != nil { found.append(account.id) }
            }
            return found.count == 1 ? found[0] : nil
        }
    }

    /// Opens a link in one account, once the person has chosen it.
    func open(_ link: MatrixLink, in account: AccountId) async {
        guard let model, let matrix = model.matrix(account) else { return }
        switch link {
        case .user(let userID):
            guard userID != model.account(account)?.address else { return }
            if let chat = model.allConversations.first(where: { $0.accountId == account && $0.dmUserId == userID && !$0.isInvite }) {
                model.navigation.open(chat.ref)
                return
            }
            let profile = try? await model.messenger.profile(accountId: account, userId: userID)
            let name = profile?.displayName.flatMap { $0.trimmingCharacters(in: .whitespaces).isEmpty ? nil : $0 } ?? userID
            ask(.message(userID: userID, name: name, account: account))
        case .room(let address, let via):
            await openRoom(address: address, via: via, eventID: nil, account: account, matrix: matrix)
        case .message(let address, let eventID, let via):
            await openRoom(address: address, via: via, eventID: eventID, account: account, matrix: matrix)
        }
    }

    private func openRoom(address: String, via: [String], eventID: String?, account: AccountId, matrix: MatrixAccount) async {
        do {
            if let roomID = try await matrix.joinedRoom(address: address) {
                show(ConversationRef(accountId: account, id: roomID), eventID: eventID)
            } else {
                ask(.join(address: address, via: via, eventID: eventID, account: account))
            }
        } catch {
            self.error = Copy.error(error)
        }
    }

    /// Asks from the window itself: a sheet or thread on top would hide the question.
    private func ask(_ question: Prompt) {
        model?.navigation.sheet = nil
        model?.navigation.thread = nil
        prompt = question
    }

    private func ask(choice: Choice) {
        model?.navigation.sheet = nil
        model?.navigation.thread = nil
        self.choice = choice
    }

    /// The answer to a prompt: start the chat or join the room, then open it.
    func confirm(_ prompt: Prompt) {
        guard let model, !isWorking else { return }
        isWorking = true
        Task {
            defer { isWorking = false }
            do {
                switch prompt {
                case .message(let userID, _, let account):
                    let ref = try await model.messenger.startDirectChat(accountId: account, userId: userID)
                    model.navigation.open(ref)
                case .join(let address, let via, let eventID, let account):
                    guard let matrix = model.matrix(account) else { return }
                    let roomID = try await matrix.joinLink(address: address, via: via)
                    show(ConversationRef(accountId: account, id: roomID), eventID: eventID)
                }
            } catch {
                self.error = Copy.error(error)
            }
        }
    }

    private func show(_ ref: ConversationRef, eventID: String?) {
        guard let model else { return }
        model.navigation.sheet = nil
        model.navigation.open(ref, eventID: eventID)
    }
}

extension View {
    /// Routes Matrix links tapped anywhere below, or opened from other apps, into Xenia.
    func matrixLinks(_ router: LinkRouter) -> some View {
        modifier(MatrixLinksModifier(router: router))
    }
}

private struct MatrixLinksModifier: ViewModifier {
    @Bindable var router: LinkRouter

    func body(content: Content) -> some View {
        content
            .environment(\.openURL, OpenURLAction { router.handle($0) })
            .onOpenURL { _ = router.handle($0) }
            .alert(title, isPresented: isPrompting, presenting: router.prompt) { prompt in
                Button("Cancel", role: .cancel) {}
                switch prompt {
                case .message:
                    Button("Message") { router.confirm(prompt) }
                        .keyboardShortcut(.defaultAction)
                case .join:
                    Button("Join") { router.confirm(prompt) }
                        .keyboardShortcut(.defaultAction)
                }
            } message: { prompt in
                switch prompt {
                case .message(let userID, let name, _):
                    Text(name == userID ? "Start a conversation with \(userID)." : "Start a conversation with \(name) (\(userID)).")
                case .join:
                    Text("You’re not in this room yet. Once you join, people in it can see you’re there.")
                }
            }
            .confirmationDialog(
                Text(AccountsCopy.chooseAccount),
                isPresented: isChoosing,
                titleVisibility: .visible,
                presenting: router.choice
            ) { choice in
                ForEach(choice.accounts, id: \.id) { account in
                    Button(account.displayTitle) {
                        Task { await router.open(choice.link, in: account.id) }
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
            .errorAlert("Couldn’t Open the Link", message: $router.error)
    }

    private var title: Text {
        switch router.prompt {
        case .message(_, let name, _): Text("Message \(name)?")
        case .join(let address, _, _, _): Text("Join \(address)?")
        case nil: Text("")
        }
    }

    private var isPrompting: Binding<Bool> {
        Binding(get: { router.prompt != nil }, set: { if !$0 { router.prompt = nil } })
    }

    private var isChoosing: Binding<Bool> {
        Binding(get: { router.choice != nil }, set: { if !$0 { router.choice = nil } })
    }
}
