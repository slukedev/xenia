import Testing
import XeniaCore
@testable import Xenia

@Suite("New Message: addresses")
struct RecipientInputTests {
    @Test("Matrix IDs are accepted whole, with or without the @", arguments: [
        ("@maya:matrix.org", "@maya:matrix.org"),
        ("maya:matrix.org", "@maya:matrix.org"),
        ("  @maya:localhost:8008 ", "@maya:localhost:8008"),
        ("@sam:[::1]:8448", "@sam:[::1]:8448"),
    ])
    func matrixValid(text: String, expected: String) {
        #expect(RecipientInput.address(text, network: .matrix) == expected)
    }

    @Test("Partial or malformed Matrix IDs aren't anyone yet", arguments: [
        "@maya", "@maya:", "@:matrix.org", "maya", "@maya:matrix.org:", "@maya:matrix.org:99999x",
        "@ma ya:matrix.org", "@maya:.org", "@maya:matrix..org", "maya@matrix.org", "@@maya:matrix.org",
    ])
    func matrixInvalid(text: String) {
        #expect(RecipientInput.address(text, network: .matrix) == nil)
    }

    @Test("XMPP addresses are bare and lowercased", arguments: [
        ("maya@example.org", "maya@example.org"),
        ("Maya@Example.org/phone", "maya@example.org"),
        ("maya@localhost", "maya@localhost"),
    ])
    func xmppValid(text: String, expected: String) {
        #expect(RecipientInput.address(text, network: .xmpp) == expected)
    }

    @Test("Partial or malformed XMPP addresses aren't anyone yet", arguments: [
        "maya", "maya@", "@example.org", "@maya:matrix.org", "maya@exa mple.org", "ma:ya@example.org", "maya@example.org.",
    ])
    func xmppInvalid(text: String) {
        #expect(RecipientInput.address(text, network: .xmpp) == nil)
    }

    @Test("A comma or semicolon ends an address; what follows is still being typed")
    func split() {
        #expect(RecipientInput.split("maya@x.org") == ([], "maya@x.org"))
        #expect(RecipientInput.split("maya@x.org,") == (["maya@x.org"], ""))
        #expect(RecipientInput.split("a@x.org; b@y.org, sa") == (["a@x.org", "b@y.org"], "sa"))
        #expect(RecipientInput.split(", ,") == ([], ""))
    }
}

@Suite("New Message: one person or a group")
struct ComposeTargetTests {
    @Test("One person is their chat, two or more a group, and New Group is a group from the first")
    func target() {
        #expect(ComposeTarget(addresses: [], asGroup: false) == .nobody)
        #expect(ComposeTarget(addresses: [], asGroup: true) == .nobody)
        #expect(ComposeTarget(addresses: ["@a:x"], asGroup: false) == .direct("@a:x"))
        #expect(ComposeTarget(addresses: ["@a:x"], asGroup: true) == .group(["@a:x"]))
        #expect(ComposeTarget(addresses: ["@a:x", "@b:x", "@c:x"], asGroup: false) == .group(["@a:x", "@b:x", "@c:x"]))
    }
}

@Suite("New Message: the To line")
struct NewMessageModelTests {
    private static func account(_ id: String, _ network: Network) -> AccountInfo {
        AccountInfo(
            id: id, network: network, name: "", title: id, color: 0, symbol: "", categoryId: nil, address: nil, server: nil,
            displayName: nil, avatarUrl: nil, deviceId: nil, state: .signedIn, connection: .connected,
            capabilities: networkCapabilities(network: network)
        )
    }

    private let matrix = Self.account("work", .matrix)
    private let xmpp = Self.account("home", .xmpp)
    private var maya: Recipient { Recipient(account: "work", address: "@maya:x.org", name: "Maya Okafor") }
    private var sam: Recipient { Recipient(account: "work", address: "@sam:x.org", name: "Sam Reyes") }
    private var jo: Recipient { Recipient(account: "home", address: "jo@y.org", name: "Jo Park") }

    private func model(from: AccountId = "work", asGroup: Bool = false) -> NewMessageModel {
        NewMessageModel(accounts: [matrix, xmpp], from: from, startsAsGroup: asGroup, known: [maya, jo, sam])
    }

    @Test("Typing filters known people; the From account's come first")
    func suggestions() {
        let compose = model()
        compose.query = "a"
        #expect(compose.suggestions.map(\.address) == ["@maya:x.org", "@sam:x.org", "jo@y.org"])
        compose.query = "jo"
        #expect(compose.suggestions.map(\.address) == ["jo@y.org"])
        compose.query = ""
        #expect(compose.suggestions.isEmpty)
        compose.isBrowsing = true
        #expect(compose.suggestions.count == 3)
    }

    @Test("Choosing someone from another account switches From while the To line is empty")
    func switchesAccount() {
        let compose = model()
        compose.add(jo)
        #expect(compose.fromID == "home")
        #expect(compose.recipients == [jo])
    }

    @Test("With someone in the To line, other accounts' people are neither suggested nor added")
    func lockedToAccount() {
        let compose = model()
        compose.add(maya)
        compose.query = "jo"
        #expect(compose.suggestions.isEmpty)
        compose.add(jo)
        #expect(compose.recipients == [maya])
        compose.query = "jo@y.org"
        #expect(compose.typed == nil)
        #expect(compose.note == ComposeCopy.sameAccount("work"))
    }

    @Test("A typed full address is offered first, in the account whose network writes it that way")
    func typedAddress() {
        let compose = model()
        compose.query = "@lee:x.org"
        #expect(compose.suggestions.first == Recipient(account: "work", address: "@lee:x.org"))
        compose.query = "lee@y.org"
        #expect(compose.suggestions.first == Recipient(account: "home", address: "lee@y.org"))
        compose.query = "@lee"
        #expect(compose.typed == nil)
        #expect(compose.note == ComposeCopy.fullAddress(.matrix))
    }

    @Test("Commas commit what they can and leave the rest to fix")
    func commas() {
        let compose = model()
        compose.query = "@lee:x.org, nobody,"
        compose.queryChanged()
        #expect(compose.recipients.map(\.address) == ["@lee:x.org"])
        #expect(compose.query == "nobody")
    }

    @Test("Backspace in the empty field selects the last person, then removes them")
    func backspace() {
        let compose = model()
        compose.add(maya)
        compose.add(sam)
        #expect(compose.backspace())
        #expect(compose.selectedToken == sam.id)
        #expect(compose.recipients.count == 2)
        #expect(compose.backspace())
        #expect(compose.recipients == [maya])
        compose.query = "s"
        #expect(!compose.backspace())
    }

    @Test("No message is needed: one person's chat opens, a group is created; a message makes it Send")
    func canSend() {
        let compose = model()
        #expect(!compose.canSend)
        #expect(compose.startTitle == nil)
        compose.add(maya)
        #expect(compose.canSend)
        #expect(compose.startTitle == ComposeCopy.open)
        compose.text = "  \n"
        #expect(compose.startTitle == ComposeCopy.open)
        compose.text = "Hi"
        #expect(compose.startTitle == nil)
        compose.text = ""
        compose.add(sam)
        #expect(compose.target == .group(["@maya:x.org", "@sam:x.org"]))
        #expect(compose.showsGroupName)
        #expect(compose.canSend)
        #expect(compose.startTitle == ComposeCopy.create)
    }

    @Test("An existing conversation is looked up for the people in the To line, and a stale answer is dropped")
    func existingConversation() {
        let compose = model()
        #expect(compose.lookup == nil)
        compose.add(maya)
        let forMaya = compose.lookup
        #expect(forMaya == ConversationLookup(account: "work", people: ["@maya:x.org"]))
        compose.add(sam)
        let forBoth = compose.lookup
        #expect(forBoth?.people == ["@maya:x.org", "@sam:x.org"])
        if let forMaya { compose.found(ConversationRef(accountId: "work", id: "!dm"), for: forMaya) }
        #expect(compose.existing == nil)
        if let forBoth { compose.found(ConversationRef(accountId: "work", id: "!group"), for: forBoth) }
        #expect(compose.existing?.id == "!group")
        #expect(compose.startTitle == ComposeCopy.open)
        #expect(!compose.showsGroupName)
        compose.remove(sam)
        #expect(compose.existing == nil)
        let group = model(asGroup: true)
        group.add(maya)
        #expect(group.lookup == nil)
    }

    @Test("An account that finishes opening while the sheet is up becomes its From")
    func accountsArrive() {
        let compose = NewMessageModel(accounts: [], from: nil, startsAsGroup: false, known: [maya])
        #expect(compose.from == nil)
        compose.update(accounts: [matrix])
        #expect(compose.fromID == "work")
        compose.add(maya)
        compose.update(accounts: [xmpp])
        #expect(compose.fromID == "home")
        #expect(compose.recipients.isEmpty)
    }

    @Test("Changing From drops the people from the other account")
    func changingFrom() {
        let compose = model()
        compose.add(maya)
        compose.setFrom("home")
        #expect(compose.recipients.isEmpty)
        #expect(compose.network == .xmpp)
    }
}
