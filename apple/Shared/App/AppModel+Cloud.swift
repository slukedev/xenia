import CryptoKit
import Foundation
import Observation
import OSLog
import XeniaCore

/// Whether this device syncs with iCloud. It's this device's own switch, as iCloud's switch for
/// an app is: turning it off here leaves your other devices as they are.
@Observable
final class CloudSyncState {
    nonisolated static let key = "xenia.cloud.sync"

    /// iCloud is signed in and this build may use it (a Mac debug build has no iCloud entitlement).
    let isAvailable: Bool
    private(set) var isOn: Bool
    @ObservationIgnored private let defaults: UserDefaults
    /// Making this device match iCloud, one pass after another.
    @ObservationIgnored var applying: Task<Void, Never>?
    @ObservationIgnored var isSigningIn = false

    init(isAvailable: Bool, defaults: UserDefaults = AppGroup.defaults) {
        self.isAvailable = isAvailable
        self.defaults = defaults
        isOn = defaults.object(forKey: Self.key) as? Bool ?? true
    }

    var isActive: Bool { isAvailable && isOn }

    func set(_ on: Bool) {
        isOn = on
        defaults.set(on, forKey: Self.key)
    }
}

extension AccountInfo {
    nonisolated var cloudNetwork: CloudNetwork {
        switch network {
        case .matrix: .matrix
        case .xmpp: .xmpp
        }
    }

    /// The same account on every device: its network and address.
    nonisolated var cloudKey: String? {
        address.map { CloudLayout.key(network: cloudNetwork.rawValue, address: $0) }
    }
}

extension CloudAccount {
    nonisolated var cloudKey: String { CloudLayout.key(network: network.rawValue, address: userID) }

    nonisolated var credentials: AccountCredentials {
        switch network {
        case .matrix: .matrix(server: homeserver, username: SignInModel.localpart(of: userID), password: password)
        case .xmpp: .xmpp(address: userID, password: password)
        }
    }
}

extension AccountCredentials {
    nonisolated var password: String {
        switch self {
        case .matrix(_, _, let password), .xmpp(_, let password), .xmppSignUp(_, _, let password, _),
             .xmppInviteLink(_, _, let password):
            password
        }
    }
}

extension OrganizeMode {
    nonisolated var cloud: CloudLayout.Mode { self == .byAccount ? .byAccount : .together }
    nonisolated init(_ mode: CloudLayout.Mode) { self = mode == .byAccount ? .byAccount : .together }
}

// MARK: - iCloud

extension AppModel {
    /// Signed out here on purpose by an older version: an empty device stays empty.
    static let signedOutHereKey = "xenia.cloud.signedOutHere"
    /// Accounts removed from this device only (iCloud still has them): not signed in again here.
    private static let declinedKey = "xenia.cloud.declined"
    /// Accounts whose saved password a server refused, with which password: tried again only
    /// once another device saves a new one.
    private static let refusedKey = "xenia.cloud.refused"
    /// When each account was last signed in by hand on this device, sync on or off: one signed
    /// in again after another device removed it stays.
    private static let signedInHereKey = "xenia.cloud.signedInHere"

    private static let log = Logger(subsystem: "dev.xenia.matrix", category: "cloud")

    func cloudAccountStore(_ network: CloudNetwork) -> CloudAccountStore {
        network == .matrix ? cloudAccounts : cloudXMPPAccounts
    }

    // MARK: The switch

    func setSyncsWithICloud(_ on: Bool) {
        guard cloud.isOn != on else { return }
        cloud.set(on)
        if on {
            cloudPreferences?.start()
            Task { await startCloudSync() }
        } else {
            cloudPreferences?.stop()
            cloudLayout?.stop()
        }
        followDraftSync()
    }

    /// Brings down what iCloud has (accounts to sign in to, how they're organized), sends up what
    /// it doesn't, and makes this device match.
    func startCloudSync() async {
        await refreshCloudState()
        guard cloud.isActive else { return }
        cloudLayout?.start()
        seedCloudLayout()
        await applyCloudLayout()
    }

    /// Another device changed something, or Xenia came back to the front: match iCloud again.
    func scheduleCloudApply() {
        guard cloud.isActive, hasStarted else { return }
        cloud.applying = Task { [weak self, previous = cloud.applying] in
            await previous?.value
            await self?.applyCloudLayout()
        }
    }

    // MARK: iCloud Keychain

    /// After signing in with a password: keep the account in iCloud Keychain (end-to-end
    /// encrypted) so your other devices sign in by themselves. Returns whether it's there.
    /// `onlyIfKept`: signing in again only refreshes a password iCloud Keychain already keeps,
    /// so turning signing in elsewhere off stays off.
    @discardableResult
    func rememberAccount(_ account: AccountInfo, password: String, onlyIfKept: Bool = false) async -> Bool {
        guard let address = account.address, let key = account.cloudKey else { return false }
        let network = account.cloudNetwork
        let server = account.server ?? ""
        guard network == .xmpp || !server.isEmpty else { return false }
        if onlyIfKept {
            guard cloudAddresses.contains(address) else { return false }
        } else {
            AppGroup.defaults.removeObject(forKey: Self.signedOutHereKey)
            Self.edit(Self.declinedKey, empty: [String]()) { declined in declined.removeAll { $0 == key } }
        }
        guard cloud.isActive, !AppEnvironment.launchFlag("XeniaNoCloud"), !password.isEmpty else { return false }
        Self.edit(Self.refusedKey, empty: [String: String]()) { refused in refused[key] = nil }
        let store = cloudAccountStore(network)
        let saved = await Self.inBackground {
            var entry = CloudAccount(network: network, homeserver: network == .matrix ? server : "", userID: address, password: password)
            // The same account signing in again keeps its recovery key.
            entry.recoveryKey = store.load(userID: address)?.recoveryKey
            return store.save(entry)
        }
        await refreshCloudState()
        return saved && cloudAddresses.contains(address)
    }

    /// Signs an account in again with the password iCloud Keychain keeps for it, if it keeps
    /// one. False when there's none or it didn't work: then the form asks.
    func signInAgainFromCloud(_ id: AccountId) async -> Bool {
        guard cloud.isActive, !AppEnvironment.launchFlag("XeniaNoCloud"),
              let account = account(id), let address = account.address else { return false }
        let store = cloudAccountStore(account.cloudNetwork)
        guard let entry = await Self.inBackground({ store.load(userID: address) }) else { return false }
        do {
            try await signInAgain(id, credentials: entry.credentials)
            return true
        } catch {
            return false
        }
    }

    /// A new device for an account whose recovery key is in iCloud Keychain reads its older
    /// messages and trusts itself at once, as signing in from iCloud does.
    func unlockWithSavedRecoveryKey(_ account: AccountInfo) async {
        guard account.network == .matrix, let address = account.address, let matrix = matrix(account.id) else { return }
        let store = cloudAccountStore(.matrix)
        guard let key = await Self.inBackground({ store.load(userID: address)?.recoveryKey }) else { return }
        do {
            try await matrix.recover(recoveryKey: key)
        } catch {
            Self.log.error("Unlocking with the saved recovery key failed: \(String(describing: error), privacy: .private)")
        }
    }

    /// The password the core keeps for an XMPP account, so turning on signing in elsewhere
    /// needn't ask for it.
    func storedXMPPPassword(_ id: AccountId) async -> String? {
        await messenger.xmppPassword(accountId: id)
    }

    /// A recovery key was made or used here. One already kept in iCloud Keychain is replaced, so
    /// your other devices never hold a key that stopped working; otherwise it goes there only if
    /// you say so. Returns whether to ask.
    @discardableResult
    func rememberRecoveryKey(_ key: String, for id: AccountId) -> Bool {
        guard let address = account(id)?.address, cloudAddresses.contains(address) else { return false }
        guard cloudRecoveryKeys.contains(address) else { return true }
        updateCloudAccount(address) { $0.recoveryKey = key }
        return false
    }

    /// Yes to keeping the recovery key in iCloud Keychain: your devices that sign in from there
    /// unlock older messages by themselves.
    func keepRecoveryKeyInCloud(_ key: String, for id: AccountId) {
        guard let address = account(id)?.address else { return }
        cloudRecoveryKeys.insert(address)
        updateCloudAccount(address) { $0.recoveryKey = key }
    }

    /// Takes the recovery key out of iCloud Keychain, on every device. The password stays, so
    /// they still sign in by themselves, then ask for the key.
    func removeRecoveryKeyFromCloud(for id: AccountId) {
        guard let address = account(id)?.address else { return }
        cloudRecoveryKeys.remove(address)
        updateCloudAccount(address) { $0.recoveryKey = nil }
    }

    private func updateCloudAccount(_ address: String, _ change: @escaping @Sendable (inout CloudAccount) -> Void) {
        let store = cloudAccounts
        Task {
            await Self.inBackground { store.update(userID: address, change) }
            await refreshCloudState()
        }
    }

    /// Turns signing in on other devices off for an account: it leaves iCloud Keychain everywhere.
    /// The devices already signed in stay signed in.
    func forgetCloudAccount(_ id: AccountId) {
        guard let account = account(id), let address = account.address else { return }
        cloudAddresses.remove(address)
        let store = cloudAccountStore(account.cloudNetwork)
        Task {
            await Self.inBackground { store.delete(userID: address) }
            await refreshCloudState()
        }
    }

    /// Removing this account here removes it from your other devices too.
    func removesEverywhere(_ account: AccountInfo) -> Bool {
        cloud.isActive && account.address.map(cloudAddresses.contains) == true
    }

    /// An account was removed here: from iCloud and every device when it was there, otherwise
    /// only here, and this device doesn't sign it in again.
    func cloudRemoved(_ account: AccountInfo, everywhere: Bool) async {
        guard let key = account.cloudKey, let address = account.address else { return }
        Self.edit(Self.signedInHereKey, empty: [String: Date]()) { signedIn in signedIn[key] = nil }
        guard everywhere else {
            Self.edit(Self.declinedKey, empty: [String]()) { declined in if !declined.contains(key) { declined.append(key) } }
            return
        }
        recordLayout { layout, now in layout.removeAccount(key, at: now) }
        let store = cloudAccountStore(account.cloudNetwork)
        await Self.inBackground { store.delete(userID: address) }
        await refreshCloudState()
    }

    @discardableResult
    func refreshCloudState() async -> [CloudAccount] {
        let saved = await Self.inBackground { [cloudAccounts, cloudXMPPAccounts] in
            cloudAccounts.loadAll() + cloudXMPPAccounts.loadAll()
        }
        let addresses = Set(saved.map(\.userID))
        let keys = Set(saved.filter { $0.recoveryKey != nil }.map(\.userID))
        if cloudAddresses != addresses { cloudAddresses = addresses }
        if cloudRecoveryKeys != keys { cloudRecoveryKeys = keys }
        return saved
    }

    /// Signs in to what iCloud Keychain has and this device doesn't: on a new device every
    /// account, later the ones added elsewhere. Each becomes its own session here (its own Matrix
    /// session, its own XMPP resource and OMEMO device), and a Matrix one then unlocks with its
    /// recovery key.
    func signInCloudAccounts() async {
        guard cloud.isActive, !cloud.isSigningIn, !AppEnvironment.launchFlag("XeniaNoCloud"),
              !AppEnvironment.launchFlag("XeniaResetSession") else { return }
        if accounts.isEmpty, AppGroup.defaults.bool(forKey: Self.signedOutHereKey) { return }
        cloud.isSigningIn = true
        defer { cloud.isSigningIn = false }
        let saved = await refreshCloudState()
        let layout = cloudLayout?.layout ?? CloudLayout()
        let waiting = Self.waiting(
            saved, here: Set(accounts.compactMap(\.cloudKey)), layout: layout,
            declined: Self.read(Self.declinedKey) ?? [], refused: Self.read(Self.refusedKey) ?? [:]
        )
        guard !waiting.isEmpty else { return }
        isSigningInFromCloud = accounts.isEmpty
        defer { isSigningInFromCloud = false }
        for entry in waiting {
            Self.log.info("Signing in from iCloud Keychain as \(entry.userID, privacy: .private)")
            let look = layout.accounts[entry.cloudKey].map { saved in
                AccountAppearance(
                    name: saved.name?.value ?? "", color: saved.color?.value ?? Self.appearance(for: accounts).color,
                    symbol: saved.symbol?.value ?? ""
                )
            }
            let added: AccountInfo
            do {
                added = try await messenger.addAccount(credentials: entry.credentials, appearance: look ?? Self.appearance(for: accounts))
                apply(accounts: messenger.accounts())
            } catch XeniaError.InvalidCredentials {
                // The password changed elsewhere: not tried again until another device saves the new one.
                Self.edit(Self.refusedKey, empty: [String: String]()) { refused in refused[entry.cloudKey] = Self.fingerprint(entry.password) }
                continue
            } catch {
                // Offline, or the server's down: tried again next time.
                continue
            }
            guard let key = entry.recoveryKey, let matrix = matrix(added.id) else { continue }
            do {
                try await matrix.recover(recoveryKey: key)
            } catch {
                Self.log.error("Unlocking with the saved recovery key failed: \(String(describing: error), privacy: .private)")
            }
        }
    }

    /// What to sign in to, in the order the accounts are arranged.
    nonisolated static func waiting(
        _ saved: [CloudAccount], here: Set<String>, layout: CloudLayout, declined: [String], refused: [String: String]
    ) -> [CloudAccount] {
        let rank = Dictionary(layout.liveAccounts.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        return saved.enumerated()
            .filter { _, entry in
                let key = entry.cloudKey
                return !here.contains(key) && !layout.isRemoved(key) && !declined.contains(key)
                    && refused[key] != fingerprint(entry.password)
            }
            .sorted { (rank[$0.element.cloudKey] ?? .max, $0.offset) < (rank[$1.element.cloudKey] ?? .max, $1.offset) }
            .map(\.element)
    }

    /// Tells passwords apart without keeping one.
    nonisolated static func fingerprint(_ password: String) -> String {
        SHA256.hash(data: Data(password.utf8)).prefix(8).map { String(format: "%02x", $0) }.joined()
    }

    // MARK: Accounts and how they're organized

    /// A change made here goes to your other devices.
    func recordLayout(_ edit: (inout CloudLayout, Date) -> Void) {
        guard cloud.isActive else { return }
        cloudLayout?.change(edit)
    }

    func recordAdded(_ account: AccountInfo) {
        guard let key = account.cloudKey else { return }
        Self.edit(Self.declinedKey, empty: [String]()) { declined in declined.removeAll { $0 == key } }
        Self.edit(Self.signedInHereKey, empty: [String: Date]()) { signedIn in signedIn[key] = .now }
        recordLayout { layout, now in
            let isNew = layout.accounts[key]?.isLive != true
            layout.addAccount(key, at: now)
            guard isNew else { return }
            layout.setLook(key, name: account.name, color: account.color, symbol: account.symbol, at: now)
            layout.setCategory(account.categoryId, of: key, at: now)
            layout.setAccountOrder(accounts.compactMap(\.cloudKey), at: now)
        }
    }

    func recordLook(_ account: AccountInfo, _ look: AccountAppearance) {
        guard let key = account.cloudKey else { return }
        recordLayout { layout, now in layout.setLook(key, name: look.name, color: look.color, symbol: look.symbol, at: now) }
    }

    func recordAccountOrder() {
        let keys = accounts.compactMap(\.cloudKey)
        recordLayout { layout, now in layout.setAccountOrder(keys, at: now) }
    }

    func recordCategory(_ id: String?, of account: AccountInfo) {
        guard let key = account.cloudKey else { return }
        recordLayout { layout, now in layout.setCategory(id, of: key, at: now) }
    }

    func recordCategory(_ category: XeniaCore.Category) {
        recordLayout { layout, now in
            let isNew = layout.categories[category.id]?.isLive != true
            layout.setCategory(id: category.id, name: category.name, color: category.color, symbol: category.symbol, at: now)
            if isNew { layout.setCategoryOrder(organize.categories.map(\.id), at: now) }
        }
    }

    func recordCategoryRemoved(_ id: String) {
        recordLayout { layout, now in layout.removeCategory(id, at: now) }
    }

    func recordCategoryOrder(_ ids: [String]) {
        recordLayout { layout, now in layout.setCategoryOrder(ids, at: now) }
    }

    func recordMode(_ mode: OrganizeMode) {
        recordLayout { layout, now in layout.setMode(mode.cloud, at: now) }
    }

    /// What this device has and iCloud doesn't goes up, stamped as older than any choice made on
    /// a device that already synced. A category another device made with the same name is the
    /// same category.
    func seedCloudLayout() {
        guard cloud.isActive, let sync = cloudLayout, sync.isRunning else { return }
        let local = accounts
        let settings = organize
        let signedIn: [String: Date] = Self.read(Self.signedInHereKey) ?? [:]
        sync.change { layout, _ in
            Self.seed(&layout, accounts: local, organize: settings, signedInHere: signedIn)
        }
    }

    /// An account signed in here after another device removed it is here again, as of when.
    nonisolated static func seed(
        _ layout: inout CloudLayout, accounts: [AccountInfo], organize: OrganizeSettings, signedInHere: [String: Date] = [:]
    ) {
        let seed = CloudLayout.seedDate
        let byName = Dictionary(
            layout.liveCategories.map { ($0.category.name.value.lowercased(), $0.id) }, uniquingKeysWith: { first, _ in first }
        )
        var sameAs: [String: String] = [:]
        for category in organize.categories where layout.categories[category.id] == nil {
            if let existing = byName[category.name.lowercased()] {
                sameAs[category.id] = existing
            } else {
                layout.setCategory(id: category.id, name: category.name, color: category.color, symbol: category.symbol, at: seed)
            }
        }
        if layout.categoryOrder == nil {
            layout.setCategoryOrder(organize.categories.map { sameAs[$0.id] ?? $0.id }, at: seed)
        }
        if layout.mode == nil { layout.setMode(organize.mode.cloud, at: seed) }
        for account in accounts {
            guard let key = account.cloudKey else { continue }
            let at: Date
            if let entry = layout.accounts[key] {
                guard let signedIn = signedInHere[key], let removed = entry.removed, !entry.isLive, signedIn > removed else { continue }
                at = signedIn
            } else {
                at = seed
            }
            layout.addAccount(key, at: at)
            layout.setLook(key, name: account.name, color: account.color, symbol: account.symbol, at: at)
            layout.setCategory(account.categoryId.map { sameAs[$0] ?? $0 }, of: key, at: at)
        }
        if layout.accountOrder == nil { layout.setAccountOrder(accounts.compactMap(\.cloudKey), at: seed) }
    }

    /// Makes this device match iCloud: accounts removed elsewhere go, the categories and the
    /// layout follow, each account takes its name, color, symbol, category and place, and
    /// accounts added elsewhere sign in.
    func applyCloudLayout() async {
        guard cloud.isActive, let sync = cloudLayout, sync.isRunning else { return }
        let signedIn: [String: Date] = Self.read(Self.signedInHereKey) ?? [:]
        for account in accounts {
            guard let key = account.cloudKey, sync.layout.isRemoved(key) else { continue }
            if Self.isSignedInSinceRemoved(key, layout: sync.layout, signedInHere: signedIn) {
                seedCloudLayout()
                continue
            }
            Self.log.info("Removing an account removed on another device")
            try? await messenger.removeAccount(accountId: account.id)
        }
        let layout = sync.layout
        let wanted = OrganizeSettings(
            mode: layout.mode.map { OrganizeMode($0.value) } ?? organize.mode,
            categories: layout.liveCategories.map {
                XeniaCore.Category(id: $0.id, name: $0.category.name.value, color: $0.category.color.value, symbol: $0.category.symbol.value)
            }
        )
        if wanted != organize, let settings = try? await messenger.setOrganizeSettings(settings: wanted) {
            apply(organize: settings)
        }
        for account in messenger.accounts() {
            guard let key = account.cloudKey, let entry = sync.layout.accounts[key], entry.isLive else { continue }
            let current = AccountAppearance(name: account.name, color: account.color, symbol: account.symbol)
            let look = AccountAppearance(
                name: entry.name?.value ?? account.name, color: entry.color?.value ?? account.color,
                symbol: entry.symbol?.value ?? account.symbol
            )
            if look != current { _ = try? await messenger.updateAccount(accountId: account.id, appearance: look) }
            if let category = sync.layout.category(of: key), category != account.categoryId {
                try? await messenger.setAccountCategory(accountId: account.id, categoryId: category)
            }
        }
        let current = messenger.accounts()
        let ordered = Self.ordered(current, by: sync.layout)
        if sync.layout.accountOrder != nil, ordered != current.map(\.id) {
            await messenger.reorderAccounts(accountIds: ordered)
        }
        apply(accounts: messenger.accounts())
        await signInCloudAccounts()
    }

    nonisolated static func isSignedInSinceRemoved(_ key: String, layout: CloudLayout, signedInHere: [String: Date]) -> Bool {
        guard let signedIn = signedInHere[key], let removed = layout.accounts[key]?.removed else { return false }
        return signedIn > removed
    }

    /// The accounts in iCloud's order; ones it doesn't know keep their place after them.
    nonisolated static func ordered(_ accounts: [AccountInfo], by layout: CloudLayout) -> [AccountId] {
        let rank = Dictionary(layout.liveAccounts.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        return accounts.enumerated()
            .sorted { (rank[$0.element.cloudKey ?? ""] ?? .max, $0.offset) < (rank[$1.element.cloudKey ?? ""] ?? .max, $1.offset) }
            .map(\.element.id)
    }

    // MARK: Helpers

    @concurrent
    nonisolated static func inBackground<T: Sendable>(_ work: @Sendable () -> T) async -> T {
        work()
    }

    private static func read<T>(_ key: String) -> T? {
        AppGroup.defaults.object(forKey: key) as? T
    }

    private static func edit<T>(_ key: String, empty: T, _ change: (inout T) -> Void) {
        var value: T = read(key) ?? empty
        change(&value)
        AppGroup.defaults.set(value, forKey: key)
    }
}
