import Foundation
import Testing
import XeniaCore
@testable import Xenia

/// Accounts and how they're organized, merged between devices. Stores are in memory: tests never
/// touch iCloud.
@MainActor
struct CloudLayoutTests {
    private static let maya = "matrix:@maya:example.org"
    private static let sam = "xmpp:sam@example.org"

    private static func at(_ seconds: TimeInterval) -> Date { Date(timeIntervalSince1970: 1_000_000 + seconds) }

    private static func account(_ address: String, network: Network = .matrix, name: String = "", color: UInt32 = 0, category: String? = nil) -> AccountInfo {
        AccountInfo(
            id: address, network: network, name: name, title: address, color: color, symbol: "", categoryId: category,
            address: address, server: "https://example.org", displayName: nil, avatarUrl: nil, deviceId: nil,
            state: .signedIn, connection: .connected, capabilities: networkCapabilities(network: network)
        )
    }

    // MARK: Merging

    @Test("Each device's change to a different field survives, whichever merges first")
    func fieldsMergeApart() {
        var base = CloudLayout()
        base.addAccount(Self.maya, at: Self.at(0))
        var phone = base
        phone.setLook(Self.maya, name: "Work", color: 3, symbol: "", at: Self.at(10))
        var mac = base
        mac.setCategory("c1", of: Self.maya, at: Self.at(20))
        let one = phone.merged(with: mac)
        #expect(one == mac.merged(with: phone))
        #expect(one.accounts[Self.maya]?.name?.value == "Work")
        #expect(one.accounts[Self.maya]?.category?.value == "c1")
    }

    @Test("The same field changed on two devices takes the newer choice")
    func newerWins() {
        var phone = CloudLayout()
        phone.addAccount(Self.maya, at: Self.at(0))
        var mac = phone
        phone.setLook(Self.maya, name: "Phone", color: 1, symbol: "", at: Self.at(30))
        mac.setLook(Self.maya, name: "Mac", color: 2, symbol: "", at: Self.at(20))
        #expect(phone.merged(with: mac).accounts[Self.maya]?.name?.value == "Phone")
        #expect(mac.merged(with: phone).accounts[Self.maya]?.color?.value == 1)
    }

    @Test("A tie settles the same way on every device")
    func tie() {
        let a = Stamped(value: "Work", at: Self.at(5))
        let b = Stamped(value: "Home", at: Self.at(5))
        #expect(a.merged(with: b) == b.merged(with: a))
    }

    @Test("A removed account stays removed until it's added again by hand")
    func tombstones() {
        var phone = CloudLayout()
        phone.addAccount(Self.maya, at: Self.at(0))
        var mac = phone
        mac.removeAccount(Self.maya, at: Self.at(10))
        // An older device that still has it, merging later, doesn't bring it back.
        let merged = phone.merged(with: mac)
        #expect(merged.isRemoved(Self.maya))
        #expect(merged.liveAccounts.isEmpty)
        // Adding a live account again changes nothing; adding a removed one brings it back.
        var again = merged
        again.addAccount(Self.maya, at: Self.at(20))
        #expect(!again.isRemoved(Self.maya))
        #expect(again.merged(with: mac).liveAccounts == [Self.maya])
    }

    @Test("Old tombstones are tidied away; recent ones and live accounts stay")
    func prunes() {
        var layout = CloudLayout()
        layout.addAccount(Self.maya, at: Self.at(0))
        layout.addAccount(Self.sam, at: Self.at(0))
        layout.removeAccount(Self.sam, at: Self.at(1))
        let soon = layout.pruned(now: Self.at(3600))
        #expect(soon.accounts.count == 2)
        let later = layout.pruned(now: Self.at(CloudLayout.tombstoneLifetime + 10))
        #expect(Array(later.accounts.keys) == [Self.maya])
    }

    @Test("Accounts read in their arranged order, and ones added since follow")
    func order() {
        var layout = CloudLayout()
        layout.addAccount(Self.maya, at: Self.at(0))
        layout.addAccount(Self.sam, at: Self.at(1))
        layout.addAccount("xmpp:lee@example.org", at: Self.at(2))
        layout.setAccountOrder([Self.sam, Self.maya], at: Self.at(3))
        #expect(layout.liveAccounts == [Self.sam, Self.maya, "xmpp:lee@example.org"])
    }

    @Test("An account in a category removed elsewhere is in none")
    func removedCategory() {
        var layout = CloudLayout()
        layout.addAccount(Self.maya, at: Self.at(0))
        layout.setCategory(id: "c1", name: "Work", color: 4, symbol: "", at: Self.at(0))
        layout.setCategory("c1", of: Self.maya, at: Self.at(1))
        #expect(layout.category(of: Self.maya) == .some("c1"))
        layout.removeCategory("c1", at: Self.at(2))
        #expect(layout.category(of: Self.maya) == .some(nil))
        #expect(layout.category(of: Self.sam) == nil)
    }

    // MARK: Seeding

    @Test("A device's own choices go up without beating ones already made, and same-named categories are one")
    func seeds() {
        var cloud = CloudLayout()
        cloud.addAccount(Self.maya, at: Self.at(0))
        cloud.setLook(Self.maya, name: "Chosen", color: 5, symbol: "", at: Self.at(0))
        cloud.setCategory(id: "theirs", name: "Work", color: 4, symbol: "", at: Self.at(0))
        let organize = OrganizeSettings(mode: .byAccount, categories: [XeniaCore.Category(id: "mine", name: "work", color: 1, symbol: "")])
        var seeded = cloud
        AppModel.seed(
            &seeded,
            accounts: [Self.account("@maya:example.org", name: "Default"), Self.account("sam@example.org", network: .xmpp, category: "mine")],
            organize: organize
        )
        #expect(seeded.accounts[Self.maya]?.name?.value == "Chosen")
        #expect(seeded.category(of: Self.sam) == .some("theirs"))
        #expect(seeded.categories["mine"] == nil)
        #expect(seeded.mode?.value == .byAccount)
        // Any real choice on another device beats a seed.
        var other = cloud
        other.setMode(.together, at: Self.at(1))
        #expect(seeded.merged(with: other).mode?.value == .together)
    }

    @Test("An account signed in here after another device removed it comes back; one signed in before stays removed")
    func signedInAfterRemoval() {
        var cloud = CloudLayout()
        cloud.addAccount(Self.maya, at: Self.at(0))
        cloud.addAccount(Self.sam, at: Self.at(0))
        cloud.removeAccount(Self.maya, at: Self.at(10))
        cloud.removeAccount(Self.sam, at: Self.at(10))
        let signedIn = [Self.maya: Self.at(20), Self.sam: Self.at(5)]
        #expect(AppModel.isSignedInSinceRemoved(Self.maya, layout: cloud, signedInHere: signedIn))
        #expect(!AppModel.isSignedInSinceRemoved(Self.sam, layout: cloud, signedInHere: signedIn))
        #expect(!AppModel.isSignedInSinceRemoved(Self.maya, layout: cloud, signedInHere: [:]))

        var seeded = cloud
        AppModel.seed(
            &seeded,
            accounts: [Self.account("@maya:example.org", name: "Back"), Self.account("sam@example.org", network: .xmpp)],
            organize: OrganizeSettings(mode: .together, categories: []), signedInHere: signedIn
        )
        #expect(seeded.liveAccounts == [Self.maya])
        #expect(seeded.isRemoved(Self.sam))
        #expect(seeded.accounts[Self.maya]?.name?.value == "Back")
        // The device that removed it, merging later, keeps it too.
        #expect(cloud.merged(with: seeded).liveAccounts == [Self.maya])
    }

    // MARK: Signing in from iCloud

    @Test("Only accounts not here, not removed, not declined and not refused with the same password sign in, in order")
    func waiting() {
        let entries = [
            CloudAccount(network: .xmpp, homeserver: "", userID: "sam@example.org", password: "new"),
            CloudAccount(homeserver: "https://example.org", userID: "@maya:example.org", password: "pw"),
            CloudAccount(homeserver: "https://example.org", userID: "@gone:example.org", password: "pw"),
            CloudAccount(homeserver: "https://example.org", userID: "@no:example.org", password: "pw"),
            CloudAccount(homeserver: "https://example.org", userID: "@here:example.org", password: "pw"),
            CloudAccount(homeserver: "https://example.org", userID: "@refused:example.org", password: "old"),
        ]
        var layout = CloudLayout()
        for entry in entries { layout.addAccount(entry.cloudKey, at: Self.at(0)) }
        layout.setAccountOrder([Self.maya, Self.sam], at: Self.at(1))
        layout.removeAccount("matrix:@gone:example.org", at: Self.at(2))
        let refused = [
            "matrix:@refused:example.org": AppModel.fingerprint("old"),
            Self.sam: AppModel.fingerprint("the one before"),
        ]
        let waiting = AppModel.waiting(
            entries, here: ["matrix:@here:example.org"], layout: layout, declined: ["matrix:@no:example.org"], refused: refused
        )
        #expect(waiting.map(\.cloudKey) == [Self.maya, Self.sam])
    }

    @Test("This device takes iCloud's order; accounts iCloud doesn't know keep their place after")
    func ordered() {
        var layout = CloudLayout()
        layout.addAccount(Self.maya, at: Self.at(0))
        layout.addAccount(Self.sam, at: Self.at(0))
        layout.setAccountOrder([Self.sam, Self.maya], at: Self.at(1))
        let here = [Self.account("@local:example.org"), Self.account("@maya:example.org"), Self.account("sam@example.org", network: .xmpp)]
        #expect(AppModel.ordered(here, by: layout) == ["sam@example.org", "@maya:example.org", "@local:example.org"])
    }

    // MARK: Two devices

    @Test("An account added on one device appears on the other, and removing it there removes it here")
    func twoDevices() throws {
        let store = MemoryStore()
        let phoneCenter = NotificationCenter()
        let macCenter = NotificationCenter()
        var clock = Self.at(0)
        let phone = CloudLayoutSync(store: store, now: { clock })
        let mac = CloudLayoutSync(store: store, now: { clock })
        var macHeard = 0
        var phoneHeard = 0
        mac.onChange = { macHeard += 1 }
        phone.onChange = { phoneHeard += 1 }
        phone.start(center: phoneCenter)
        mac.start(center: macCenter)

        phone.change { layout, now in
            layout.addAccount(Self.sam, at: now)
            layout.setLook(Self.sam, name: "Friends", color: 2, symbol: "", at: now)
        }
        Self.arrive(CloudLayoutSync.key, at: macCenter)
        #expect(macHeard == 1)
        #expect(mac.layout.liveAccounts == [Self.sam])
        #expect(mac.layout.accounts[Self.sam]?.name?.value == "Friends")

        clock = Self.at(10)
        mac.change { layout, now in layout.removeAccount(Self.sam, at: now) }
        Self.arrive(CloudLayoutSync.key, at: phoneCenter)
        #expect(phoneHeard == 1)
        #expect(phone.layout.isRemoved(Self.sam))
        // Nothing new: no echo.
        Self.arrive(CloudLayoutSync.key, at: phoneCenter)
        #expect(phoneHeard == 1)
    }

    @Test("Both devices change at once: each keeps the other's change after the store's last write wins")
    func concurrentWrites() throws {
        let store = MemoryStore()
        let phone = CloudLayoutSync(store: store, now: { Self.at(5) })
        let mac = CloudLayoutSync(store: store, now: { Self.at(6) })
        let phoneCenter = NotificationCenter()
        phone.start(center: phoneCenter)
        mac.start(center: NotificationCenter())
        phone.change { layout, now in layout.addAccount(Self.maya, at: now) }
        // The Mac never heard of the phone's write, and its own replaces it in iCloud.
        mac.change { layout, now in layout.addAccount(Self.sam, at: now) }
        Self.arrive(CloudLayoutSync.key, at: phoneCenter)
        #expect(Set(phone.layout.liveAccounts) == [Self.maya, Self.sam])
        // And the phone puts its account back up.
        let stored = try #require(CloudLayout.decode(store.values[CloudLayoutSync.key] as? Data ?? Data()))
        #expect(Set(stored.liveAccounts) == [Self.maya, Self.sam])
    }

    @Test("A layout from a newer Xenia is read but never overwritten")
    func newerVersion() throws {
        let store = MemoryStore()
        var future = CloudLayout()
        future.version = CloudLayout.currentVersion + 1
        future.addAccount(Self.maya, at: Self.at(0))
        let written = try #require(future.encoded())
        store.values[CloudLayoutSync.key] = written
        let sync = CloudLayoutSync(store: store, now: { Self.at(1) })
        sync.start(center: NotificationCenter())
        #expect(sync.layout.liveAccounts == [Self.maya])
        sync.change { layout, now in layout.addAccount(Self.sam, at: now) }
        #expect(store.values[CloudLayoutSync.key] as? Data == written)
    }

    @Test("Another iCloud account's layout replaces this one rather than mixing two people's")
    func iCloudAccountChanged() throws {
        let store = MemoryStore()
        let center = NotificationCenter()
        let sync = CloudLayoutSync(store: store, now: { Self.at(1) })
        sync.start(center: center)
        sync.change { layout, now in layout.addAccount(Self.maya, at: now) }
        var theirs = CloudLayout()
        theirs.addAccount(Self.sam, at: Self.at(0))
        let data = try #require(theirs.encoded())
        store.values[CloudLayoutSync.key] = data
        center.post(
            name: NSUbiquitousKeyValueStore.didChangeExternallyNotification, object: nil,
            userInfo: [NSUbiquitousKeyValueStoreChangeReasonKey: NSUbiquitousKeyValueStoreAccountChange]
        )
        #expect(sync.layout.liveAccounts == [Self.sam])
    }

    @Test("Without iCloud nothing syncs, whatever the switch says")
    func unavailable() throws {
        let suite = "xenia.tests.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let off = CloudSyncState(isAvailable: false, defaults: defaults)
        #expect(off.isOn)
        #expect(!off.isActive)
        let on = CloudSyncState(isAvailable: true, defaults: defaults)
        on.set(false)
        #expect(!CloudSyncState(isAvailable: true, defaults: defaults).isActive)
        // A sync that hasn't started writes nothing.
        let store = MemoryStore()
        CloudLayoutSync(store: store).change { layout, now in layout.addAccount(Self.maya, at: now) }
        #expect(store.values.isEmpty)
    }

    private static func arrive(_ key: String, at center: NotificationCenter) {
        center.post(
            name: NSUbiquitousKeyValueStore.didChangeExternallyNotification, object: nil,
            userInfo: [NSUbiquitousKeyValueStoreChangedKeysKey: [key]]
        )
    }
}
