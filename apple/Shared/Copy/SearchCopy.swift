import Foundation

/// The words search results are put in.
enum SearchCopy {
    static let you = String(localized: "You")

    /// Before a result's words: who said them.
    static func saidBy(_ sender: String) -> String {
        String(localized: "search.saidBy", defaultValue: "\(sender): ", comment: "Before a search result's words: who said them (Maya: )")
    }

    static func found(_ count: Int) -> String {
        String(localized: "^[\(count) result](inflect: true)")
    }
}
