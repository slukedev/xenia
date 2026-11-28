import Foundation
import Observation
import XeniaCore

/// What a sign-in form is for: a new account, or one that was signed out.
enum SignInPurpose: Hashable {
    case add
    case again(AccountId)
}

/// The Matrix sign-in form: fields, the live check of the server, and signing in.
@Observable
final class SignInModel {
    enum ServerCheck: Equatable {
        case idle
        case checking
        case ready
        /// Something's wrong; the message says what, in words. Only a server that answered that
        /// it can't work with Xenia blocks signing in: one that couldn't be reached (offline,
        /// say) gets to try, and signing in says what went wrong.
        case problem(String, blocksSignIn: Bool)
    }

    let purpose: SignInPurpose

    /// Editing the details takes the last error away: it was about what was there before.
    var username = "" {
        didSet {
            takeServer(from: username)
            if username != oldValue { error = nil }
        }
    }
    var password = "" {
        didSet { if password != oldValue { error = nil } }
    }
    var server: String
    var isEditingServer = false
    private(set) var serverCheck: ServerCheck = .idle
    private(set) var isSigningIn = false
    var error: String?

    init(server: String, purpose: SignInPurpose = .add, username: String = "") {
        self.server = server
        self.purpose = purpose
        self.username = username
    }

    /// Signing in again keeps the account: its name and server stay as they were.
    var isAccountFixed: Bool { purpose != .add }

    var canSubmit: Bool {
        !isSigningIn
            && !Self.localpart(of: username).isEmpty
            && !password.isEmpty
            && !server.trimmingCharacters(in: .whitespaces).isEmpty
            && !isProblem
    }

    private var isProblem: Bool {
        if case .problem(_, blocksSignIn: true) = serverCheck { true } else { false }
    }

    /// "https://matrix.example.org/" reads as "matrix.example.org".
    var serverDisplay: String {
        Self.display(server)
    }

    nonisolated static func display(_ server: String) -> String {
        var text = server.trimmingCharacters(in: .whitespaces)
        for prefix in ["https://", "http://"] where text.hasPrefix(prefix) {
            text.removeFirst(prefix.count)
        }
        while text.hasSuffix("/") { text.removeLast() }
        return text
    }

    /// "@maya:example.org" fills in the server; a bare "maya" keeps the server field's value.
    private func takeServer(from input: String) {
        let trimmed = input.trimmingCharacters(in: .whitespaces)
        guard trimmed.hasPrefix("@") || trimmed.contains(":"),
              let colon = trimmed.firstIndex(of: ":") else { return }
        let host = String(trimmed[trimmed.index(after: colon)...])
        if !host.isEmpty, !host.contains(" "), host != server {
            server = host
        }
    }

    nonisolated static func localpart(of input: String) -> String {
        var text = input.trimmingCharacters(in: .whitespaces)
        if text.hasPrefix("@") { text.removeFirst() }
        if let colon = text.firstIndex(of: ":") { text = String(text[..<colon]) }
        return text
    }

    /// Checks the server after a pause in typing: that it's a Matrix server, offers password
    /// sign-in and has the sync Xenia needs, so problems show before pressing Sign In.
    func checkServer(with messenger: Messenger) async {
        let address = server.trimmingCharacters(in: .whitespaces)
        guard !address.isEmpty else {
            serverCheck = .idle
            return
        }
        serverCheck = .checking
        do {
            try await Task.sleep(for: .milliseconds(450))
        } catch {
            return  // A newer address is being checked.
        }
        await runCheck(address, with: messenger)
    }

    private func runCheck(_ address: String, with messenger: Messenger) async {
        do {
            let info = try await messenger.checkMatrixServer(address: address)
            // The core's calls don't stop when the task is cancelled: a slow answer about an
            // earlier address must not replace the current one's.
            guard !Task.isCancelled, address == server.trimmingCharacters(in: .whitespaces) else { return }
            if !info.supportsPassword {
                serverCheck = .problem(Copy.error(XeniaError.PasswordLoginUnsupported), blocksSignIn: true)
            } else if !info.supportsSlidingSync {
                serverCheck = .problem(Copy.error(XeniaError.SlidingSyncUnsupported), blocksSignIn: true)
            } else {
                serverCheck = .ready
            }
        } catch {
            guard !Task.isCancelled, address == server.trimmingCharacters(in: .whitespaces) else { return }
            serverCheck = .problem(Copy.error(error), blocksSignIn: false)
        }
    }

    /// Signs in; returns the account on success.
    func signIn(model: AppModel) async -> AccountInfo? {
        guard canSubmit else { return nil }
        isSigningIn = true
        error = nil
        let credentials = AccountCredentials.matrix(server: server, username: Self.localpart(of: username), password: password)
        do {
            let account: AccountInfo?
            switch purpose {
            case .add:
                account = try await model.addAccount(credentials, appearance: nil)
            case .again(let id):
                try await model.signInAgain(id, credentials: credentials)
                account = model.account(id)
            }
            isSigningIn = false
            return account
        } catch {
            self.error = Copy.error(error)
            isSigningIn = false
            // The earlier check may have failed only for the moment: look again, so the server's
            // status matches what signing in just found.
            if case .problem(_, blocksSignIn: false) = serverCheck {
                await runCheck(server.trimmingCharacters(in: .whitespaces), with: model.messenger)
            }
            return nil
        }
    }
}

/// The XMPP sign-in form: an address and a password; the server is found from the address.
@Observable
final class XMPPSignInModel {
    let purpose: SignInPurpose

    var address = "" {
        didSet { if address != oldValue { error = nil } }
    }
    var password = "" {
        didSet { if password != oldValue { error = nil } }
    }
    private(set) var isSigningIn = false
    /// Whether the address's domain hosts an XMPP server Xenia can sign in to, checked as the
    /// address is typed.
    private(set) var serverCheck: SignInModel.ServerCheck = .idle
    var error: String?

    init(purpose: SignInPurpose = .add, address: String = "") {
        self.purpose = purpose
        self.address = address
    }

    var isAccountFixed: Bool { purpose != .add }

    /// Checks the domain after a pause in typing. Run it as a task keyed by `server`, so a new
    /// domain cancels the check of the one before; the core's check signs in to nothing.
    func checkServer(with messenger: Messenger) async {
        guard let domain = server else {
            serverCheck = .idle
            return
        }
        serverCheck = .checking
        do {
            try await Task.sleep(for: .milliseconds(400))
        } catch {
            return  // The domain changed while waiting.
        }
        let result = await messenger.checkXmppServer(address: domain)
        // The core's check doesn't stop when the task is cancelled: an answer about an earlier
        // domain must not replace the current one's.
        guard !Task.isCancelled, domain == server else { return }
        serverCheck = Self.checkState(for: result, domain: domain)
    }

    /// The mark and words for what the check found. A server that answered that it can't be
    /// used blocks signing in; one that couldn't be reached (offline, say) gets to try.
    static func checkState(for result: XmppServerCheck, domain: String) -> SignInModel.ServerCheck {
        switch result {
        case .ready: .ready
        case .invalidAddress: .idle
        case .notAServer: .problem(OnboardingCopy.notAnXMPPServer(domain), blocksSignIn: true)
        case .certificateInvalid: .problem(OnboardingCopy.invalidCertificate, blocksSignIn: true)
        case .insecure: .problem(OnboardingCopy.insecureServer, blocksSignIn: true)
        case .unreachable: .problem(OnboardingCopy.unreachableServer(domain), blocksSignIn: false)
        }
    }

    private var isProblem: Bool {
        if case .problem(_, blocksSignIn: true) = serverCheck { true } else { false }
    }

    /// "luke@example.org": the part after the @, once there is one.
    var server: String? { Self.domain(of: address) }

    nonisolated static func domain(of address: String) -> String? {
        let trimmed = address.trimmingCharacters(in: .whitespaces)
        guard let at = trimmed.lastIndex(of: "@") else { return nil }
        let domain = trimmed[trimmed.index(after: at)...].prefix { $0 != "/" }
        guard !domain.isEmpty, !trimmed[..<at].isEmpty, !domain.contains(" ") else { return nil }
        return String(domain)
    }

    var canSubmit: Bool {
        !isSigningIn && server != nil && !password.isEmpty && !isProblem
    }

    func signIn(model: AppModel) async -> AccountInfo? {
        guard canSubmit else { return nil }
        isSigningIn = true
        error = nil
        let credentials = AccountCredentials.xmpp(address: address.trimmingCharacters(in: .whitespaces), password: password)
        do {
            let account: AccountInfo?
            switch purpose {
            case .add:
                account = try await model.addAccount(credentials, appearance: nil)
            case .again(let id):
                try await model.signInAgain(id, credentials: credentials)
                account = model.account(id)
            }
            isSigningIn = false
            return account
        } catch {
            self.error = AccountsCopy.addError(error, network: .xmpp)
            isSigningIn = false
            return nil
        }
    }
}
