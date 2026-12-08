#if DEBUG
import XeniaCore
import SwiftUI

private enum NewMessagePreview {
    static func account(_ id: String, _ title: String, _ network: Network) -> AccountInfo {
        AccountInfo(
            id: id, network: network, name: title, title: title, color: 0, symbol: "", categoryId: nil,
            address: network == .matrix ? "@luke:localhost" : "luke@localhost", server: nil, displayName: nil, avatarUrl: nil,
            deviceId: nil, state: .signedIn, connection: .connected, capabilities: networkCapabilities(network: network)
        )
    }

    static let work = account("work", "Work", .matrix)
    static let home = account("home", "Home", .xmpp)

    static let known: [Recipient] = [
        Recipient(account: "work", address: "@maya:localhost", name: "Maya Okafor"),
        Recipient(account: "work", address: "@sam:localhost", name: "Sam Reyes"),
        Recipient(account: "home", address: "jo@localhost", name: "Jo Park"),
        Recipient(account: "work", address: "@christopher.montgomery-wellington:a-very-long-homeserver.example.org",
                  name: "Christopher Montgomery-Wellington III"),
        Recipient(account: "work", address: "@priya:localhost", name: "Priya Natarajan"),
    ]

    static func model(
        accounts: [AccountInfo] = [work],
        asGroup: Bool = false,
        query: String = "",
        people: [Int] = [],
        name: String = "",
        text: String = "",
        sending: Bool = false,
        error: String? = nil
    ) -> NewMessageModel {
        let compose = NewMessageModel(accounts: accounts, from: accounts.first?.id, startsAsGroup: asGroup, known: known)
        for index in people { compose.add(known[index]) }
        compose.query = query
        compose.groupName = name
        compose.text = text
        compose.stage(sending: sending, error: error)
        return compose
    }
}

private struct Sheet: View {
    let compose: NewMessageModel
    var body: some View {
        NewMessageView(compose: compose)
            .environment(AppModel())
            #if os(macOS)
            .frame(width: 540, height: 480)
            #endif
    }
}

#Preview("Empty") { Sheet(compose: NewMessagePreview.model()) }
#Preview("Two Accounts") { Sheet(compose: NewMessagePreview.model(accounts: [NewMessagePreview.work, NewMessagePreview.home])) }
#Preview("Typing a Name") { Sheet(compose: NewMessagePreview.model(accounts: [NewMessagePreview.work, NewMessagePreview.home], query: "a")) }
#Preview("Full Address") { Sheet(compose: NewMessagePreview.model(query: "@lee:matrix.org")) }
#Preview("Not an Address") { Sheet(compose: NewMessagePreview.model(query: "@lee")) }
#Preview("One Person") { Sheet(compose: NewMessagePreview.model(people: [0], text: "Are we still on for climbing tonight?")) }
#Preview("Group") { Sheet(compose: NewMessagePreview.model(people: [0, 1, 4])) }
#Preview("Named Group") { Sheet(compose: NewMessagePreview.model(people: [0, 1, 4], name: "Climbing", text: "Who's in for Thursday?")) }
#Preview("Long Names") { Sheet(compose: NewMessagePreview.model(query: "chris", people: [3, 0, 1, 4])) }
#Preview("Sending") { Sheet(compose: NewMessagePreview.model(people: [0], text: "Are we still on for climbing tonight?", sending: true)) }
#Preview("Failed") {
    Sheet(compose: NewMessagePreview.model(people: [0, 1], text: "Who's in for Thursday?", error: "Couldn’t reach the server. Check your connection and try again."))
}
#Preview("New Group") { Sheet(compose: NewMessagePreview.model(asGroup: true)) }
#Preview("No Accounts") { Sheet(compose: NewMessagePreview.model(accounts: [])) }
#endif
