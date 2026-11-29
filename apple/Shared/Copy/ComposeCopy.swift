import Foundation
import XeniaCore

/// New Message and Add People.
enum ComposeCopy {
    static let newMessage = String(localized: "New Message")
    static let newGroup = String(localized: "New Group")
    static let to = String(localized: "To:", comment: "Label of the recipients line in New Message")
    static let from = String(localized: "From:", comment: "Label of the account line in New Message")
    static let name = String(localized: "Name:", comment: "Label of the group name line in New Message")
    static let groupName = String(localized: "Group Name")
    static let addPeople = String(localized: "Add People")
    static let message = String(localized: "Message")
    static let send = String(localized: "Send")
    static let create = String(localized: "Create", comment: "Makes the group in New Message without a first message")
    static let open = String(localized: "Open", comment: "Opens the chat with the one person in New Message without a first message")
    static let sending = String(localized: "Sending")
    static let noAccounts = String(localized: "No Accounts")
    static let addAccount = String(localized: "Add Account")

    static func remove(_ name: String) -> String {
        String(localized: "Remove \(name)")
    }

    static func addressPrompt(_ network: Network) -> String {
        switch network {
        case .matrix: AccountsCopy.matrixAddressPrompt
        case .xmpp: AccountsCopy.addressPrompt
        }
    }

    /// Typed text that isn't anyone yet.
    static func fullAddress(_ network: Network) -> String {
        switch network {
        case .matrix: String(localized: "Type their full address, like @maya:matrix.org.")
        case .xmpp: String(localized: "Type their full address, like maya@example.org.")
        }
    }

    /// Someone from another account typed in while the To line already has people.
    static func sameAccount(_ account: String) -> String {
        String(localized: "Only people on \(account) can be added.")
    }
}
