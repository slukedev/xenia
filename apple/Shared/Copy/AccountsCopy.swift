import Foundation
import XeniaCore

/// The words for accounts, networks and how the lists are organized.
enum AccountsCopy {
    // MARK: Networks

    static func networkName(_ network: Network) -> String {
        switch network {
        case .matrix: String(localized: "Matrix", comment: "The Matrix messaging network")
        case .xmpp: String(localized: "XMPP", comment: "The XMPP messaging network")
        }
    }

    // MARK: Accounts

    static let accounts = String(localized: "Accounts")
    static let addAccount = String(localized: "Add Account")
    static let addAccountEllipsis = String(localized: "Add Account…")
    static let account = String(localized: "Account")
    static let welcomeTitle = String(localized: "Xenia")
    static let name = String(localized: "Name")
    /// The name an account goes by in Xenia, as Mail calls an account's own name.
    static let accountDescription = String(localized: "Description", comment: "The name an account goes by in Xenia only")
    static let profile = String(localized: "Profile")
    static let profileFooter = String(localized: "People you chat with see this name and photo.")
    static let inXenia = String(localized: "In Xenia", comment: "Settings for how an account looks in Xenia, seen only by you")
    static let inXeniaFooter = String(localized: "Only you see these.")
    static let color = String(localized: "Color")
    static let symbol = String(localized: "Symbol")
    static let address = String(localized: "Address")
    static let password = String(localized: "Password")
    static let server = String(localized: "Server")
    static let signIn = String(localized: "Sign In")
    static let signInAgain = String(localized: "Sign In Again")
    static let signingIn = String(localized: "Signing In…")
    static let removeAccount = String(localized: "Remove Account")
    static let remove = String(localized: "Remove")
    static let chooseAccount = String(localized: "Choose Account")
    static let from = String(localized: "From", comment: "The account a new conversation starts from")
    static let addressPrompt = String(localized: "name@example.org")
    static let scanCode = String(localized: "Scan Code", comment: "Scan an XMPP account's QR code")

    /// Why adding or signing in to an account failed.
    static func addError(_ error: Error, network: Network) -> String {
        if case .Unsupported? = error as? XeniaError {
            return String(localized: "Xenia can’t sign in to \(networkName(network)) accounts in this version.")
        }
        return Copy.error(error)
    }

    /// The palette's colors, in its order, for VoiceOver.
    static func colorName(_ index: Int) -> String {
        switch index {
        case 0: String(localized: "Red")
        case 1: String(localized: "Orange")
        case 2: String(localized: "Green")
        case 3: String(localized: "Teal")
        case 4: String(localized: "Blue")
        case 5: String(localized: "Indigo")
        case 6: String(localized: "Purple")
        case 7: String(localized: "Pink")
        default: String(localized: "Brown")
        }
    }

    static let createAccount = String(localized: "Create Account")
    static let matrixAddressPrompt = String(localized: "name or @name:server")
    static let required = String(localized: "Required")
    static let username = String(localized: "Username")
    static let findServer = String(localized: "Find a server and create an account")

    static func removeTitle(_ account: String) -> String {
        String(localized: "Remove “\(account)”?")
    }

    static let removeEverywhere = String(localized: "Remove from All Devices")
    static let removeEverywhereMessage = String(localized: "It’s removed from all your devices.")

    static func removeMessage(isOnly: Bool) -> String {
        isOnly
            ? String(localized: "Its conversations and keys leave this device.")
            : String(localized: "Its conversations and keys leave this device. Other accounts stay as they are.")
    }

    /// The banner on an account that needs signing in again.
    static func signedOutTitle(_ account: String?) -> String {
        guard let account else { return String(localized: "Signed Out") }
        return String(localized: "\(account) Is Signed Out", comment: "An account that needs signing in again")
    }

    static func signedOutMessage(_ reason: SignOutReason?) -> String {
        switch reason {
        case .sessionRevoked?: String(localized: "This device was signed out from another one.")
        case .restoreFailed?: String(localized: "Xenia couldn’t open this account.")
        case .keysChanged?: String(localized: "This device’s encryption keys don’t match. Sign in again to fix it.")
        case nil: String(localized: "Sign in again to get new messages.")
        }
    }

    /// What an account's row says while it isn't simply connected.
    static func status(_ account: AccountInfo) -> String? {
        if account.needsSignIn { return String(localized: "Signed Out") }
        if account.isRestoring { return nil }
        switch account.connection {
        case .connected, .connecting: return nil
        case .offline: return String(localized: "Offline")
        case .error: return String(localized: "Can’t Connect")
        }
    }

    /// A list's subtitle while a connection isn't normal; it names the account when it's only
    /// one of several.
    static func connection(_ state: ConnectionState, account: String?) -> String? {
        guard let text = ConnectionCopy.subtitle(state) else { return nil }
        guard let account else { return text }
        return String(localized: "\(account): \(text)", comment: "An account's name, then how its connection is")
    }

    /// The composer's placeholder when there are several accounts: which one sends.
    static func composerPlaceholder(account: String?) -> String {
        guard let account else { return String(localized: "Message") }
        return String(localized: "Message · \(account)", comment: "The composer's placeholder, naming the sending account")
    }

    /// VoiceOver, after a conversation's name: which account it's in.
    static func inAccount(_ account: String) -> String {
        String(localized: "in \(account)", comment: "VoiceOver: the account a conversation belongs to")
    }

    /// A tab's VoiceOver value: "3 unread".
    static func unread(_ count: Int) -> String {
        String(localized: "\(count) unread")
    }

    // MARK: Organize

    static let organize = String(localized: "Organize")
    static let together = String(localized: "Together", comment: "Every account's conversations in one list")
    static let byAccount = String(localized: "By Account", comment: "A page of conversations per account")
    static let categories = String(localized: "Categories")
    static let category = String(localized: "Category")
    static let addCategory = String(localized: "Add Category")
    static let newCategory = String(localized: "New Category…")
    static let noCategory = String(localized: "None", comment: "An account in no category")
    static let deleteCategory = String(localized: "Delete Category")
    static let allMessages = String(localized: "All Messages")
    static let all = String(localized: "All")
    static let messages = String(localized: "Messages")

    static func suggestion(_ suggestion: CategorySuggestion) -> String {
        switch suggestion {
        case .work: String(localized: "Work")
        case .personal: String(localized: "Personal")
        }
    }

    static func modeName(_ mode: OrganizeMode) -> String {
        switch mode {
        case .together: together
        case .byAccount: byAccount
        }
    }

    // MARK: Filter

    static let unreadFilter = String(localized: "Unread")
    static let pinnedFilter = String(localized: "Pinned")
    static let chatsAndRooms = String(localized: "Chats and Rooms")
    static let chats = String(localized: "Chats")
    static let rooms = String(localized: "Rooms")
    static let markAllRead = String(localized: "Mark All as Read")
    static let accountSettings = String(localized: "Account Settings…")

    /// A list's subtitle when it gathers several accounts: "3 Accounts".
    static func accountCount(_ count: Int) -> String {
        String(localized: "\(count) Accounts", comment: "How many accounts a list gathers")
    }

    static let editCategories = String(localized: "Edit Categories…")
    static let signInAgainEllipsis = String(localized: "Sign In Again…")
    static let removeAccountEllipsis = String(localized: "Remove Account…")

    /// VoiceOver, on a sidebar row: its unread count, a mention, and any trouble.
    static func sidebarValue(unread: Int, mentioned: Bool, status: String?) -> String {
        var parts: [String] = []
        if let status { parts.append(status) }
        if unread > 0 { parts.append(self.unread(unread)) }
        if mentioned { parts.append(String(localized: "Mentions you")) }
        return parts.formatted(.list(type: .and, width: .narrow))
    }

    static let filter = String(localized: "Filter")
    static let clearFilter = String(localized: "Clear Filter")

    static func filterName(_ filter: ListFilter) -> String {
        switch filter {
        case .all: all
        case .unread: unreadFilter
        case .pinned: pinnedFilter
        case .archived: String(localized: "Archived")
        }
    }

    static func kindName(_ kind: Scope?) -> String {
        switch kind {
        case nil: chatsAndRooms
        case .chats?: chats
        case .rooms?: rooms
        }
    }

    // MARK: Encryption

    static let encrypted = String(localized: "End-to-End Encrypted")
    static let notEncrypted = String(localized: "Not Encrypted")

    static func protocolName(_ value: EncryptionProtocol) -> String {
        switch value {
        case .megolm: String(localized: "Megolm", comment: "Matrix's encryption protocol")
        case .omemo: String(localized: "OMEMO", comment: "XMPP's encryption protocol")
        case .omemo2: String(localized: "OMEMO 2", comment: "The current version of XMPP's encryption protocol")
        }
    }

    static let sentFrom = String(localized: "Sent From", comment: "The account messages in a conversation go from")
}
