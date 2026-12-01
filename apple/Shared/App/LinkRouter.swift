import Foundation
import Observation
import XeniaCore
import SwiftUI

/// Matrix links (matrix.to and `matrix:`) open in Xenia, in a Matrix account: a person opens
/// your chat with them, a room or message opens there. With several Matrix accounts, the one
/// already in the room (or chatting with the person) opens it; otherwise Xenia asks which.
/// Anything that would start or join something new asks first. XMPP links and invitations go
/// through `openOnboarding`.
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

    /// What an XMPP link would do, in one account, waiting for a yes.
    enum XMPPPrompt: Identifiable {
        case addContact(link: String, address: String, name: String?, account: AccountId)
        case message(address: String, body: String?, account: AccountId)
        case join(address: String, account: AccountId)
        /// A person or a group: the answer says which.
        case address(address: String, account: AccountId)

        var id: String {
            switch self {
            case .addContact(let link, _, _, let account): "contact" + account + link
            case .message(let address, _, let account): "message" + account + address
            case .join(let address, let account): "join" + account + address
            case .address(let address, let account): "address" + account + address
            }
        }
    }

    /// An XMPP link that more than one XMPP account could act on, waiting for a choice.
    struct XMPPChoice: Identifiable {
        let route: OnboardingRoute
        let accounts: [AccountInfo]

        var id: String { accounts.map(\.id).joined() }
    }

    var prompt: Prompt?
    var choice: Choice?
    var xmppPrompt: XMPPPrompt?
    var xmppChoice: XMPPChoice?
    /// An XMPP link that needs an account, with none to use.
    var needsXMPPAccount = false
    var error: String?
    /// A link whose words name another place than it goes, waiting for a yes.
    var mismatchedLink: URL?
    private(set) var isWorking = false
    @ObservationIgnored weak var model: AppModel?

    /// For `openURL`: Matrix and XMPP links are handled here, everything else goes to the system.
    func handle(_ url: URL) -> OpenURLAction.Result {
        if let wrapped = Self.unwrapConfirmation(url) {
            mismatchedLink = wrapped
            return .handled
        }
        if url.scheme?.lowercased() == "xmpp" {
            Task { await openOnboarding(url.absoluteString) }
            return .handled
        }
        guard let link = parseMatrixLink(url: url.absoluteString) else { return .systemAction }
        Task { await open(link) }
        return .handled
    }

    private static let confirmScheme = "xenia-confirm"

    /// A link to ask about before opening, for a message's text to carry.
    static func confirmation(for url: URL) -> URL {
        var parts = URLComponents()
        parts.scheme = confirmScheme
        parts.path = "open"
        parts.queryItems = [URLQueryItem(name: "url", value: url.absoluteString)]
        return parts.url ?? url
    }

    private static func unwrapConfirmation(_ url: URL) -> URL? {
        guard url.scheme == confirmScheme,
              let value = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.first(where: { $0.name == "url" })?.value
        else { return nil }
        return URL(string: value)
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

    // MARK: XMPP links

    /// An `xmpp:` link or invitation, opened, scanned or pasted. It comes from anyone, so it
    /// only ever leads to a question or a form: an invitation opens Create Account filled in, a
    /// contact code asks before adding them, a chat or group asks before starting or joining.
    /// Conversations already here open as they are.
    func openOnboarding(_ text: String) async {
        guard let model else { return }
        await model.gate.wait()
        guard let parsed = OnboardingRoute.parse(text) else {
            error = OnboardingCopy.unreadableLink
            return
        }
        let accounts = model.accounts.filter { $0.network == .xmpp && $0.isSignedIn }
        let route = OnboardingRoute.route(parsed.link, raw: parsed.raw, accounts: accounts.map(\.id))
        switch route {
        case .createAccount(let prefill):
            await present(.createXMPPAccount(prefill))
        case .needsAccount:
            await uncover()
            needsXMPPAccount = true
        case .openChat(let address, let body, let ids):
            if let existing = existingConversation(address, in: ids) {
                if let body { await fillDraft(existing, with: body) }
                show(existing, eventID: nil)
            } else {
                await decide(route, among: accounts)
            }
        case .joinGroup(let address, let ids), .openAddress(let address, let ids):
            if let existing = existingConversation(address, in: ids) {
                show(existing, eventID: nil)
            } else {
                await decide(route, among: accounts)
            }
        case .addContact:
            await decide(route, among: accounts)
        }
    }

    /// The account the person chose for an XMPP link.
    func choose(_ choice: XMPPChoice, account: AccountId) async {
        guard let prompt = Self.prompt(for: choice.route, account: account) else { return }
        await uncover()
        xmppPrompt = prompt
    }

    /// Adds the person whose contact code made a new account, once it's signed in.
    func redeem(_ link: String, in account: AccountId) {
        guard let model else { return }
        Task {
            await model.gate.wait(for: account)
            do {
                let ref = try await model.messenger.redeemContactLink(accountId: account, link: link)
                show(ref, eventID: nil)
            } catch {
                self.error = Copy.error(error)
            }
        }
    }

    /// The answer to an XMPP link's question.
    func confirm(_ prompt: XMPPPrompt) {
        guard let model, !isWorking else { return }
        isWorking = true
        Task {
            defer { isWorking = false }
            do {
                let ref: ConversationRef
                switch prompt {
                case .addContact(let link, _, _, let account):
                    ref = try await model.messenger.redeemContactLink(accountId: account, link: link)
                case .message(let address, let body, let account):
                    ref = try await model.messenger.startDirectChat(accountId: account, userId: address)
                    if let body { await fillDraft(ref, with: body) }
                case .address(let address, let account):
                    // Answered Message: a group's answer is sent as `.join`.
                    ref = try await model.messenger.startDirectChat(accountId: account, userId: address)
                case .join(let address, let account):
                    ref = try await model.messenger.join(accountId: account, address: address)
                }
                show(ref, eventID: nil)
            } catch {
                self.error = Copy.error(error)
            }
        }
    }

    /// Add Account, for a link that needs an XMPP account. The welcome screen is already it.
    func addAccount() {
        guard let model, model.phase != .welcome else { return }
        model.navigation.sheet = .addAccount
    }

    private func decide(_ route: OnboardingRoute, among accounts: [AccountInfo]) async {
        await uncover()
        if accounts.count == 1, let prompt = Self.prompt(for: route, account: accounts[0].id) {
            xmppPrompt = prompt
        } else {
            xmppChoice = XMPPChoice(route: route, accounts: accounts)
        }
    }

    private static func prompt(for route: OnboardingRoute, account: AccountId) -> XMPPPrompt? {
        switch route {
        case .addContact(let link, let address, let name, _): .addContact(link: link, address: address, name: name, account: account)
        case .openChat(let address, let body, _): .message(address: address, body: body, account: account)
        case .joinGroup(let address, _): .join(address: address, account: account)
        case .openAddress(let address, _): .address(address: address, account: account)
        case .createAccount, .needsAccount: nil
        }
    }

    private func existingConversation(_ address: String, in accounts: [AccountId]) -> ConversationRef? {
        guard let model else { return nil }
        let wanted = address.lowercased()
        return model.allConversations.first { accounts.contains($0.accountId) && !$0.isInvite && $0.id.lowercased() == wanted }?.ref
    }

    /// A link's message goes into the composer for the person to send, never over a draft
    /// they already have.
    private func fillDraft(_ ref: ConversationRef, with body: String) async {
        guard let model else { return }
        let draft = await model.messenger.loadDraft(conversation: ref, threadRoot: nil) ?? ""
        guard draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        await model.messenger.saveDraft(conversation: ref, threadRoot: nil, text: body)
    }

    /// One sheet at a time: whatever is up goes first.
    private func present(_ sheet: Navigation.Sheet) async {
        guard let model, model.navigation.sheet != sheet else { return }
        await uncover()
        model.navigation.sheet = sheet
    }

    /// Asks from the window itself, once a sheet that was up has gone: iPhone won't show a
    /// question while a sheet is still leaving.
    private func uncover() async {
        guard let model else { return }
        let hadSheet = model.navigation.sheet != nil
        model.navigation.sheet = nil
        model.navigation.thread = nil
        if hadSheet { try? await Task.sleep(for: .milliseconds(500)) }
    }
}

extension View {
    /// Routes Matrix and XMPP links tapped anywhere below, or opened from other apps, into Xenia.
    func appLinks(_ router: LinkRouter) -> some View {
        modifier(AppLinksModifier(router: router))
    }
}

private struct AppLinksModifier: ViewModifier {
    @Bindable var router: LinkRouter
    @Environment(\.openURL) private var systemOpenURL

    func body(content: Content) -> some View {
        content
            .environment(\.openURL, OpenURLAction { router.handle($0) })
            .onOpenURL { _ = router.handle($0) }
            .alert(title, isPresented: isPrompting, presenting: router.prompt) { prompt in
                Button("Cancel", role: .cancel) {}
                switch prompt {
                case .message:
                    Button(OnboardingCopy.message) { router.confirm(prompt) }
                        .keyboardShortcut(.defaultAction)
                case .join:
                    Button(OnboardingCopy.join) { router.confirm(prompt) }
                        .keyboardShortcut(.defaultAction)
                }
            } message: { prompt in
                switch prompt {
                case .message(let userID, let name, _):
                    Text(OnboardingCopy.startConversation(name: name, address: userID))
                case .join:
                    Text(OnboardingCopy.joinRoomMessage)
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
            .alert(
                Text(OnboardingCopy.linkTitle(router.mismatchedLink?.host() ?? router.mismatchedLink?.absoluteString ?? "")),
                isPresented: Binding(get: { router.mismatchedLink != nil }, set: { if !$0 { router.mismatchedLink = nil } }),
                presenting: router.mismatchedLink
            ) { url in
                Button("Cancel", role: .cancel) {}
                Button(OnboardingCopy.open) {
                    if url.scheme?.lowercased() == "xmpp" || parseMatrixLink(url: url.absoluteString) != nil {
                        _ = router.handle(url)
                    } else {
                        systemOpenURL(url)
                    }
                }
            } message: { url in
                Text(verbatim: url.absoluteString)
            }
            .modifier(XMPPLinkPrompts(router: router))
            .errorAlert("Couldn’t Open the Link", message: $router.error)
    }

    private var title: Text {
        switch router.prompt {
        case .message(_, let name, _): Text(OnboardingCopy.messageTitle(name))
        case .join(let address, _, _, _): Text(OnboardingCopy.joinTitle(address))
        case nil: Text(verbatim: "")
        }
    }

    private var isPrompting: Binding<Bool> {
        Binding(get: { router.prompt != nil }, set: { if !$0 { router.prompt = nil } })
    }

    private var isChoosing: Binding<Bool> {
        Binding(get: { router.choice != nil }, set: { if !$0 { router.choice = nil } })
    }
}

/// The questions XMPP links ask before anything happens.
private struct XMPPLinkPrompts: ViewModifier {
    @Bindable var router: LinkRouter

    func body(content: Content) -> some View {
        content
            .alert(xmppTitle, isPresented: isPromptingXMPP, presenting: router.xmppPrompt) { prompt in
                Button("Cancel", role: .cancel) {}
                switch prompt {
                case .addContact:
                    Button(OnboardingCopy.add) { router.confirm(prompt) }
                        .keyboardShortcut(.defaultAction)
                case .message:
                    Button(OnboardingCopy.message) { router.confirm(prompt) }
                        .keyboardShortcut(.defaultAction)
                case .join:
                    Button(OnboardingCopy.join) { router.confirm(prompt) }
                        .keyboardShortcut(.defaultAction)
                case .address(let address, let account):
                    Button(OnboardingCopy.message) { router.confirm(prompt) }
                        .keyboardShortcut(.defaultAction)
                    Button(OnboardingCopy.joinGroup) { router.confirm(LinkRouter.XMPPPrompt.join(address: address, account: account)) }
                }
            } message: { prompt in
                switch prompt {
                case .addContact(_, let address, let name, _):
                    // The name is the code's own say: the address is who they really are.
                    if name != nil { Text(verbatim: address) }
                case .join:
                    Text(OnboardingCopy.joinMessage)
                case .message, .address:
                    EmptyView()
                }
            }
            .confirmationDialog(
                Text(AccountsCopy.chooseAccount),
                isPresented: isChoosingXMPP,
                titleVisibility: .visible,
                presenting: router.xmppChoice
            ) { choice in
                ForEach(choice.accounts, id: \.id) { account in
                    Button(account.displayTitle) {
                        Task { await router.choose(choice, account: account.id) }
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
            .alert(OnboardingCopy.needsAccountTitle, isPresented: $router.needsXMPPAccount) {
                Button("Cancel", role: .cancel) {}
                Button(AccountsCopy.addAccount) { router.addAccount() }
                    .keyboardShortcut(.defaultAction)
            } message: {
                Text(OnboardingCopy.needsAccountMessage)
            }
    }

    private var xmppTitle: Text {
        switch router.xmppPrompt {
        case .addContact(_, let address, let name, _): Text(OnboardingCopy.addTitle(name ?? address))
        case .message(let address, _, _): Text(OnboardingCopy.messageTitle(address))
        case .join(let address, _): Text(OnboardingCopy.joinTitle(address))
        case .address(let address, _): Text(OnboardingCopy.openTitle(address))
        case nil: Text(verbatim: "")
        }
    }

    private var isPromptingXMPP: Binding<Bool> {
        Binding(get: { router.xmppPrompt != nil }, set: { if !$0 { router.xmppPrompt = nil } })
    }

    private var isChoosingXMPP: Binding<Bool> {
        Binding(get: { router.xmppChoice != nil }, set: { if !$0 { router.xmppChoice = nil } })
    }
}
