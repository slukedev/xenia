import Foundation
import Synchronization
import Testing
@testable import Xenia

/// iCloud Keychain's items, in memory: tests never touch the real keychain.
nonisolated final class MemoryAccountItems: CloudAccountItems {
    private let stored = Mutex<[String: Data]>([:])
    /// Off for a group the build isn't signed for: writes fail.
    let isWritable: Bool

    init(isWritable: Bool = true) {
        self.isWritable = isWritable
    }

    var slots: [String] { stored.withLock { $0.keys.sorted() } }

    func all() -> [(slot: String, data: Data)] {
        stored.withLock { $0.sorted { $0.key < $1.key }.map { ($0.key, $0.value) } }
    }

    func data(slot: String) -> Data? { stored.withLock { $0[slot] } }

    func write(_ data: Data, slot: String, label: String) -> Bool {
        guard isWritable else { return false }
        stored.withLock { $0[slot] = data }
        return true
    }

    func remove(slot: String) { _ = stored.withLock { $0.removeValue(forKey: slot) } }
    func removeAll() { stored.withLock { $0.removeAll() } }
}

struct CloudAccountStoreTests {
    private static let maya = CloudAccount(homeserver: "https://example.org", userID: "@maya:example.org", password: "one")
    private static let sam = CloudAccount(homeserver: "https://example.org", userID: "@sam:example.org", password: "two")

    @Test("Deleting every account leaves nothing in iCloud Keychain, whichever goes first", arguments: [true, false])
    func deleteBoth(firstGoesFirst: Bool) {
        let items = MemoryAccountItems()
        let store = CloudAccountStore(items: items)
        store.save(Self.maya)
        store.save(Self.sam)
        #expect(store.loadAll().map(\.userID) == [Self.maya.userID, Self.sam.userID])
        let order = firstGoesFirst ? [Self.maya, Self.sam] : [Self.sam, Self.maya]
        for account in order { store.delete(userID: account.userID) }
        #expect(store.loadAll().isEmpty)
        #expect(items.slots.isEmpty)
    }

    @Test("Once the first account is gone, a saved account keeps its own item")
    func updateAfterFirstGoes() {
        let items = MemoryAccountItems()
        let store = CloudAccountStore(items: items)
        store.save(Self.maya)
        store.save(Self.sam)
        store.delete(userID: Self.maya.userID)
        store.update(userID: Self.sam.userID) { $0.recoveryKey = "key" }
        #expect(items.slots == [CloudAccountStore.slot(for: Self.sam.userID)])
        #expect(store.load(userID: Self.sam.userID)?.recoveryKey == "key")
    }

    @Test("Accounts move out of the group the extensions share, and only once they're safe")
    func migrates() throws {
        let legacy = MemoryAccountItems()
        let data = try JSONEncoder().encode(Self.maya)
        _ = legacy.write(data, slot: CloudAccountStore.firstSlot, label: "")
        let items = MemoryAccountItems()
        let store = CloudAccountStore(items: items, legacy: legacy)
        #expect(store.loadAll() == [Self.maya])
        #expect(items.slots == [CloudAccountStore.firstSlot])
        #expect(legacy.slots.isEmpty)
    }

    @Test("An item an older version changed in the shared group since the move replaces the moved copy")
    func migratesNewerLegacy() throws {
        let items = MemoryAccountItems()
        _ = items.write(try JSONEncoder().encode(Self.maya), slot: CloudAccountStore.firstSlot, label: "")
        var changed = Self.maya
        changed.password = "new"
        changed.recoveryKey = "key"
        let legacy = MemoryAccountItems()
        _ = legacy.write(try JSONEncoder().encode(changed), slot: CloudAccountStore.firstSlot, label: "")
        let store = CloudAccountStore(items: items, legacy: legacy)
        #expect(store.loadAll() == [changed])
        #expect(legacy.slots.isEmpty)
    }

    @Test("An item stays in the shared group while the app's group can't take it")
    func staysWhenUnwritable() throws {
        let legacy = MemoryAccountItems()
        _ = legacy.write(try JSONEncoder().encode(Self.maya), slot: CloudAccountStore.firstSlot, label: "")
        let store = CloudAccountStore(items: MemoryAccountItems(isWritable: false), legacy: legacy)
        store.migrate()
        #expect(legacy.slots == [CloudAccountStore.firstSlot])
    }

    @Test("XMPP accounts each keep their own item, never the first account's")
    func xmppSlots() {
        let items = MemoryAccountItems()
        let store = CloudAccountStore(items: items, network: .xmpp)
        let sam = CloudAccount(network: .xmpp, homeserver: "", userID: "sam@example.org", password: "one")
        let lee = CloudAccount(network: .xmpp, homeserver: "", userID: "lee@example.org", password: "two")
        store.save(sam)
        store.save(lee)
        #expect(items.slots == ["xmpp:lee@example.org", "xmpp:sam@example.org"])
        #expect(Set(store.loadAll().map(\.userID)) == [sam.userID, lee.userID])
        store.delete(userID: sam.userID)
        #expect(store.loadAll() == [lee])
    }

    @Test("An item saved before XMPP had any reads as Matrix")
    func olderItemsAreMatrix() throws {
        let old = Data(#"{"homeserver":"https://example.org","userID":"@maya:example.org","password":"one"}"#.utf8)
        let account = try JSONDecoder().decode(CloudAccount.self, from: old)
        #expect(account.network == .matrix)
        #expect(account == Self.maya)
    }

    @Test("Without the app's own group, accounts stay where they are and still load")
    func keepsWhenUnmovable() throws {
        let legacy = MemoryAccountItems()
        _ = legacy.write(try JSONEncoder().encode(Self.maya), slot: CloudAccountStore.firstSlot, label: "")
        let store = CloudAccountStore(items: MemoryAccountItems(isWritable: false), legacy: legacy)
        #expect(store.loadAll() == [Self.maya])
        store.delete(userID: Self.maya.userID)
        #expect(legacy.slots.isEmpty)
    }
}
