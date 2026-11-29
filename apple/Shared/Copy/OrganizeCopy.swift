import Foundation
import XeniaCore

/// The words of the lists' organizing: empty states, the filter's titles and the Organize page.
enum OrganizeCopy {
    static let chooseAccounts = String(localized: "Choose Accounts")
    static let previousAccount = String(localized: "Show Previous Account", comment: "Mac menu: the page of the account before this one")
    static let nextAccount = String(localized: "Show Next Account", comment: "Mac menu: the page of the account after this one")
    static let showSidebar = String(localized: "Show Sidebar", comment: "Mac View menu")
    static let hideSidebar = String(localized: "Hide Sidebar", comment: "Mac View menu")

    static func emptyCategoryTitle(_ name: String) -> String {
        String(localized: "No Accounts in \(name)", comment: "A category no account is in yet")
    }

    /// An empty list under a filter: "No Unread Chats", "No Pinned Conversations".
    static func emptyFilterTitle(_ query: ListQuery) -> String {
        switch (query.filter, query.kind) {
        case (.unread, nil): String(localized: "No Unread Conversations")
        case (.unread, .chats?): String(localized: "No Unread Chats")
        case (.unread, .rooms?): String(localized: "No Unread Rooms")
        case (.pinned, nil): String(localized: "No Pinned Conversations")
        case (.pinned, .chats?): String(localized: "No Pinned Chats")
        case (.pinned, .rooms?): String(localized: "No Pinned Rooms")
        case (_, .chats?): String(localized: "No Chats")
        case (_, .rooms?): String(localized: "No Rooms")
        case (_, nil): String(localized: "No Conversations")
        }
    }

    /// The Organize row's value in Settings.
    static func value(_ settings: OrganizeSettings) -> String {
        AccountsCopy.modeName(settings.mode)
    }

    /// Under the two layouts: what the chosen one does, said only where it isn't obvious.
    static func modeFooter(_ mode: OrganizeMode, accounts: Int) -> String {
        switch mode {
        case .together: String(localized: "Every account in one list.")
        case .byAccount where accounts < 2: String(localized: "With more than one account, each gets its own page.")
        case .byAccount: String(localized: "Each account on its own page. Swipe between them.")
        }
    }

    static let categoryName = String(localized: "Category Name")
    static let newCategoryTitle = String(localized: "New Category")
    static let edit = String(localized: "Edit")
    static let editEllipsis = String(localized: "Edit…")
    static let done = String(localized: "Done")
    static let add = String(localized: "Add")
    static let rename = String(localized: "Rename")
    static let save = String(localized: "Save")
    static let cancel = String(localized: "Cancel")

    static func deleteTitle(_ name: String) -> String {
        String(localized: "Delete “\(name)”?")
    }

    static let deleteMessage = String(localized: "Its accounts stay; they’re just in no category.")
}
