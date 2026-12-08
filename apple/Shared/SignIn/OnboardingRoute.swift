import Foundation
import XeniaCore

/// What a new XMPP account starts from: typed by hand, or read from an invitation.
struct SignUpPrefill: Hashable, Identifiable {
    var server = ""
    /// Fixed by the invitation when it names one.
    var username: String?
    /// The invitation to sign up with, when there is one: the account is made from it, on its
    /// server.
    var link: String?
    /// Someone's contact code to add once the account exists.
    var contactLink: String?

    var id: Self { self }
}

/// Where a scanned, pasted or opened XMPP link leads. Nothing here acts: every route that
/// starts or adds something is confirmed by the person first.
enum OnboardingRoute: Equatable {
    case createAccount(SignUpPrefill)
    case addContact(link: String, address: String, name: String?, accounts: [AccountId])
    case openChat(address: String, body: String?, accounts: [AccountId])
    case joinGroup(address: String, accounts: [AccountId])
    /// A person or a group: the person chooses.
    case openAddress(address: String, accounts: [AccountId])
    /// The link needs an XMPP account and can't make one.
    case needsAccount

    /// Longer than any real invitation: anything past it isn't read at all.
    nonisolated static let maxLength = 4096

    /// The link in `text`, trimmed, if it's one Xenia understands.
    nonisolated static func parse(_ text: String) -> (raw: String, link: OnboardingLink)? {
        let raw = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !raw.isEmpty, raw.count <= maxLength, let link = parseOnboardingLink(text: raw) else { return nil }
        return (raw, link)
    }

    /// `accounts` are the signed-in XMPP accounts, in the person's order.
    static func route(_ link: OnboardingLink, raw: String, accounts: [AccountId]) -> OnboardingRoute {
        switch link {
        case .signUp(let server, let username, let isInvite):
            return .createAccount(SignUpPrefill(server: server, username: username, link: isInvite ? raw : nil))
        case .invitePage(let host):
            return .createAccount(SignUpPrefill(server: host, link: raw))
        case .contact(let address, let name, _, let canSignUp):
            if !accounts.isEmpty {
                return .addContact(link: raw, address: address, name: name.flatMap(clean), accounts: accounts)
            }
            guard canSignUp else { return .needsAccount }
            let server = XMPPSignInModel.domain(of: address) ?? ""
            return .createAccount(SignUpPrefill(server: server, link: raw, contactLink: raw))
        case .chat(let address, let body):
            guard !accounts.isEmpty else { return .needsAccount }
            return .openChat(address: address, body: body.flatMap(cleanBody), accounts: accounts)
        case .group(let address, _):
            guard !accounts.isEmpty else { return .needsAccount }
            return .joinGroup(address: address, accounts: accounts)
        case .address(let address):
            guard !accounts.isEmpty else { return .needsAccount }
            return .openAddress(address: address, accounts: accounts)
        }
    }

    /// A name from a link, shown in a question: one line, not too long, never empty.
    static func clean(_ name: String) -> String? {
        let line = name.components(separatedBy: .newlines).joined(separator: " ").trimmingCharacters(in: .whitespaces)
        guard !line.isEmpty else { return nil }
        return line.count > 64 ? String(line.prefix(64)) + "…" : line
    }

    /// A draft from a link goes into the composer, never out on its own.
    static func cleanBody(_ body: String) -> String? {
        let trimmed = body.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        return String(trimmed.prefix(2000))
    }
}

/// The part of Create Account a failure is about, so its words show beside that field.
enum SignUpField: Hashable {
    case server, username, password, invitation

    static func of(_ error: Error) -> SignUpField? {
        switch error as? XeniaError {
        case .RegistrationClosed?, .NotAServer?, .ServerUnreachable?, .CertificateInvalid?, .InsecureServer?:
            .server
        case .UsernameTaken?, .InvalidUsername?:
            .username
        case .WeakPassword?:
            .password
        case .InviteInvalid?:
            .invitation
        default:
            nil
        }
    }
}

/// What a contact code is shared as.
enum ContactCode {
    /// The link as a URL for the share sheet, so apps that know `xmpp:` can open it; plain text
    /// otherwise.
    static func url(for link: String) -> URL? {
        guard let url = URL(string: link), let scheme = url.scheme, !scheme.isEmpty else { return nil }
        return url
    }
}
