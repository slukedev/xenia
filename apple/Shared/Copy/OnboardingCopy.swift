import Foundation

/// The words for making XMPP accounts, invitations, QR codes and contact codes.
enum OnboardingCopy {
    // MARK: Create Account

    static let create = String(localized: "Create", comment: "Creates a new XMPP account on its server")
    static let invitation = String(localized: "Invitation")
    static let usernamePrompt = String(localized: "name")
    static let serverPrompt = String(localized: "example.org")

    // MARK: Checking the server

    static let invalidCertificate = String(localized: "This server’s certificate isn’t valid.")
    static let insecureServer = String(localized: "This server doesn’t offer a secure connection.")

    static func notAnXMPPServer(_ domain: String) -> String {
        String(localized: "\(domain) doesn’t have an XMPP server.", comment: "Under the server while signing in to XMPP")
    }

    static func unreachableServer(_ domain: String) -> String {
        String(localized: "Can’t reach \(domain) right now.", comment: "Under the server while signing in to XMPP; signing in can still be tried")
    }

    // MARK: Codes and links

    #if os(macOS)
    static let useInvitation = String(localized: "Use Invitation…", comment: "Opens a sheet to paste or drop an XMPP invitation link or QR code")
    static let useInvitationTitle = String(localized: "Use Invitation", comment: "Title of the sheet to paste or drop an XMPP invitation link or QR code")
    #endif
    static let dropPrompt = String(localized: "Drop a Code or Link")
    static let chooseImage = String(localized: "Choose Image…")
    static let linkPrompt = String(localized: "xmpp:name@example.org")
    static let open = String(localized: "Open")
    static let notACode = String(localized: "Not an XMPP Code")
    static let nothingFound = String(localized: "Xenia couldn’t find an XMPP link there. Try another image or link.")
    static let noCameraAccess = String(localized: "No Camera Access")
    static let noCamera = String(localized: "No Camera")
    static let openSettings = String(localized: "Open Settings")

    // MARK: Opening links

    static let unreadableLink = String(localized: "Xenia can’t open this link. Check it and try again.")
    static let needsAccountTitle = String(localized: "No XMPP Account")
    static let needsAccountMessage = String(localized: "Add an XMPP account to use this link.")
    static let add = String(localized: "Add", comment: "Adds a person as a contact")
    static let message = String(localized: "Message", comment: "Starts a chat")
    static let join = String(localized: "Join")
    static let joinGroup = String(localized: "Join Group")
    static let joinMessage = String(localized: "Once you join, people in the group can see you’re there.")

    static func addTitle(_ name: String) -> String {
        String(localized: "Add \(name)?", comment: "Confirms adding a contact from their code")
    }

    static func messageTitle(_ address: String) -> String {
        String(localized: "Message \(address)?")
    }

    static func joinTitle(_ address: String) -> String {
        String(localized: "Join \(address)?")
    }

    static func openTitle(_ address: String) -> String {
        String(localized: "Open \(address)?", comment: "An XMPP address that may be a person or a group")
    }

    static let joinRoomMessage = String(localized: "You’re not in this room yet. Once you join, people in it can see you’re there.")

    static func linkTitle(_ host: String) -> String {
        String(localized: "Open \(host)?", comment: "A link that goes somewhere other than its text says")
    }

    static func startConversation(name: String, address: String) -> String {
        name == address
            ? String(localized: "Start a conversation with \(address).")
            : String(localized: "Start a conversation with \(name) (\(address)).", comment: "A person's name, then their Matrix ID")
    }

    // MARK: Share Contact

    static let shareContact = String(localized: "Share Contact")
    static let showCode = String(localized: "Show Code")
    static let share = String(localized: "Share")
    static let copy = String(localized: "Copy")
    static let copied = String(localized: "Copied")
    static let codeFailed = String(localized: "Couldn’t Make Your Code")
    static let tryAgain = String(localized: "Try Again")

    static func codeLabel(_ address: String) -> String {
        String(localized: "QR code for \(address)", comment: "VoiceOver: the account's contact code")
    }
}
