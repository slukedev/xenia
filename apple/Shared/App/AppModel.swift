import Foundation
import OSLog
import Observation
import XeniaCore
import SwiftUI
#if os(iOS)
import UIKit
#endif

/// The app's state, mirrored from the Rust core. One per process.
///
/// The core reports through `MessengerEvents`; this class holds what the views draw and forwards
/// what the person does. It never decides a network's rules itself (which list a conversation
/// belongs in, what counts as unread, the lists' order): those come from the core, worked out off
/// the main thread, and are only assigned here.
@Observable
final class AppModel {
    enum Phase: Equatable {
        /// Opening the saved accounts.
        case launching
        /// No accounts on this device: the welcome screen.
        case welcome
        case ready
    }

    private(set) var phase: Phase = .launching
    /// Every account, in the person's order.
    private(set) var accounts: [AccountInfo] = []
    private(set) var organize = OrganizeSettings(mode: .together, categories: [])
    private(set) var suggestedCategories: [SuggestedCategory] = []

    // MARK: Lists

    /// Every account's conversations in one list.
    let together = ListBox()
    /// Each account's own list. Only replaced when accounts come or go.
    private(set) var accountLists: [AccountId: ListBox] = [:]
    /// Each category's list. Only replaced when categories come or go.
    private(set) var categoryLists: [String: ListBox] = [:]
    /// Every account's first full list has arrived.
    private(set) var listsLoaded = false
    /// What the lists show: the filter menu's choices.
    private(set) var query = ListQuery.plain
    /// Whether the latest change to the lists is small enough to animate: a message moving one
    /// conversation to the top. A first sync or a catch-up reorders many rows while their
    /// previews fill in, and animating that slides rows over each other.
    private(set) var animatesListChanges = false
    /// The list on screen is last launch's, until the live one has arrived.
    private(set) var isShowingSavedList = false

    /// Every known conversation, unobserved: views read one through `conversation(_:)`.
    @ObservationIgnored private(set) var directory = ConversationDirectory()
    @ObservationIgnored private var conversationBoxes: [ConversationRef: ConversationBox] = [:]

    /// One conversation, observed on its own: a message in another doesn't draw its views again.
    func conversation(_ ref: ConversationRef) -> ConversationSummary? {
        if let box = conversationBoxes[ref] { return box.summary }
        let box = ConversationBox(summary: directory.byRef[ref])
        conversationBoxes[ref] = box
        return box.summary
    }

    /// Every known conversation, newest first, unobserved (for search and Siri, read once).
    var allConversations: [ConversationSummary] { directory.ordered }

    /// Whether each open conversation is end-to-end encrypted, as its timeline last said.
    private(set) var timelineEncryption: [ConversationRef: EncryptionState] = [:]

    func setTimelineEncryption(_ state: EncryptionState, for ref: ConversationRef) {
        if timelineEncryption[ref] != state { timelineEncryption[ref] = state }
    }

    /// The open conversation's timeline knows best; the list's summary until it has said.
    func encryptionState(_ ref: ConversationRef) -> EncryptionState? {
        timelineEncryption[ref] ?? conversation(ref)?.encryption
    }

    /// Changes made from a list (read, pinned, muted, archived, left), shown until the core's
    /// lists have them.
    private(set) var pending: [ConversationRef: PendingChange] = [:]
    /// Done on the server, waiting for the lists to say so.
    @ObservationIgnored private var settling: [ConversationRef: ContinuousClock.Instant] = [:]

    func begin(_ change: PendingChange, for ref: ConversationRef) {
        var merged = pending[ref] ?? PendingChange()
        if let value = change.isUnread { merged.isUnread = value }
        if let value = change.isPinned { merged.isPinned = value }
        if let value = change.isMuted { merged.isMuted = value }
        if let value = change.isArchived { merged.isArchived = value }
        if change.isLeaving { merged.isLeaving = true }
        pending[ref] = merged
        settling[ref] = nil
    }

    func settle(_ ref: ConversationRef) {
        guard let change = pending[ref] else { return }
        if change.isShown(in: directory.byRef[ref]) {
            pending[ref] = nil
        } else {
            settling[ref] = .now
        }
    }

    func revert(_ ref: ConversationRef) {
        pending[ref] = nil
        settling[ref] = nil
    }

    /// Settled changes the lists now show go; one the lists never confirm goes after a while,
    /// so the core's word wins in the end.
    private func settlePending() {
        guard !settling.isEmpty else { return }
        let now = ContinuousClock.now
        for (ref, since) in settling {
            let change = pending[ref]
            if change == nil || change?.isShown(in: directory.byRef[ref]) == true || now - since > .seconds(5) {
                pending[ref] = nil
                settling[ref] = nil
            }
        }
    }

    func list(_ source: ListSource) -> ListBox {
        switch source {
        case .together: together
        case .account(let id): accountLists[id] ?? Self.emptyBox
        case .category(let id): categoryLists[id] ?? Self.emptyBox
        }
    }

    private static let emptyBox = ListBox(isLoaded: true)

    // MARK: Accounts

    func account(_ id: AccountId?) -> AccountInfo? {
        guard let id else { return nil }
        return accounts.first { $0.id == id }
    }

    /// With several accounts, rows wear their account's badge and composers name the account.
    var hasSeveralAccounts: Bool { accounts.count > 1 }

    /// Organize lays out several accounts; with one, it's there only once it has categories.
    var showsOrganize: Bool { hasSeveralAccounts || !organize.categories.isEmpty }

    var signedInAccounts: [AccountInfo] { accounts.filter(\.isSignedIn) }

    /// The Matrix side of an account, for what only Matrix has.
    func matrix(_ id: AccountId?) -> MatrixAccount? {
        guard let id else { return nil }
        return messenger.matrix(accountId: id)
    }

    /// Accounts where something can be started: signed in, and able to.
    func accounts(where can: (AccountCapabilities) -> Bool) -> [AccountInfo] {
        signedInAccounts.filter { can($0.capabilities) }
    }

    /// Each account's chat backup and this device's verification, once its core has said.
    private(set) var encryption: [AccountId: EncryptionStatus] = [:]
    /// What each account's connection says to the lists. A connection coming up says nothing for
    /// its first two seconds, so a normal launch doesn't flash "Connecting…".
    private(set) var connectionNotices: [AccountId: ConnectionState] = [:]
    @ObservationIgnored private var noticeTasks: [AccountId: Task<Void, Never>] = [:]
    /// "Not Now" on an account's Verify prompt, until the next launch.
    var verifyBannerDismissed: Set<AccountId> = []
    /// From the saved lists: accounts whose verify card was showing, until the live status says.
    private(set) var savedNeedsVerification: Set<AccountId> = []

    /// A failed action's message, shown in an alert over the whole window.
    var errorMessage: String?
    /// The verification in progress, shown as a sheet.
    var verification: VerificationModel?

    /// Each Matrix account's signed-in devices, loaded when its settings ask.
    private(set) var devices: [AccountId: [Session]] = [:]
    private(set) var devicesFailed: Set<AccountId> = []
    /// How many people each account blocks, once Settings has looked.
    var blockedCounts: [AccountId: Int] = [:]
    /// What Xenia's caches take on this device, once Settings has looked.
    private(set) var storage: StorageUsage?
    /// Whether this device lets Xenia notify, as Settings last checked.
    private(set) var notificationPermission: SettingsCopy.Permission?

    let navigation = Navigation()
    let links = LinkRouter()
    @ObservationIgnored private let spotlight = ConversationIndex()
    let push = PushRegistrar()
    /// Settings follow the iCloud account across devices (nil without iCloud).
    let cloudPreferences: CloudPreferences?
    /// Drafts between your devices; nil without iCloud (a Mac debug build, or signed out of it).
    @ObservationIgnored let draftSync: DraftSync?
    @ObservationIgnored let cloudAccounts = CloudAccountStore()
    @ObservationIgnored let cloudXMPPAccounts = CloudAccountStore.xmpp()
    /// This device's Sync with iCloud switch.
    let cloud: CloudSyncState
    /// Which accounts there are and how they're organized, between your devices; nil without iCloud.
    @ObservationIgnored let cloudLayout: CloudLayoutSync?
    /// The accounts kept in iCloud Keychain, by address, so other devices sign in by themselves.
    var cloudAddresses: Set<String> = []
    /// Those whose recovery key is in iCloud Keychain too, for Chat Backup to say so.
    var cloudRecoveryKeys: Set<String> = []
    /// Signing in from iCloud Keychain on launch, for the launch screen's words.
    var isSigningInFromCloud = false
    let preferences = Preferences()
    let media: MediaLoader
    let linkPreviews: LinkPreviews
    let notifier: Notifier
    /// Opens for each account once it's restored: actions on the saved lists wait on it.
    @ObservationIgnored let gate = AccountGate()

    @ObservationIgnored let messenger: Messenger
    /// Xenia is in front: the app is active with a conversation window showing. Only then does
    /// a conversation mark what arrives as read.
    private(set) var isActive = true

    init() {
        let config = AppEnvironment.clientConfig(srvResolver: SrvLookup())
        let events = MessengerEvents()
        let secrets = AppEnvironment.secretStore()
        messenger = Messenger(config: config, secrets: secrets, listener: events)
        let saved = AppEnvironment.launchFlag("XeniaResetSession") ? [] : savedAccounts(secrets: secrets)
        media = MediaLoader(messenger: messenger, gate: gate)
        linkPreviews = LinkPreviews(messenger: messenger, media: media)
        notifier = Notifier()
        cloudPreferences = CloudPreferences.systemStore.map { [preferences] in CloudPreferences(preferences: preferences, store: $0) }
        draftSync = CloudPreferences.systemStore.map { DraftSync(store: $0) }
        cloud = CloudSyncState(isAvailable: CloudPreferences.systemStore != nil)
        cloudLayout = CloudPreferences.systemStore.map { CloudLayoutSync(store: $0) }
        events.model = self
        notifier.model = self
        push.model = self
        links.model = self
        navigation.categoryOfAccount = { [weak self] id in self?.account(id)?.categoryId }
        media.fallbackAccount = { [weak self] in self?.signedInAccounts.first?.id }
        draftSync?.onReceive = { [weak self] entry in self?.receive(draft: entry) }
        preferences.onChange = { [weak self] in self?.applyPreferences() }
        applyPreferences()
        cloudLayout?.onChange = { [weak self] in self?.scheduleCloudApply() }
        if cloud.isActive { cloudPreferences?.start() }
        Task { await refreshCloudState() }
        if !saved.isEmpty {
            // Accounts saved here: open straight into the app's shell, with the lists as they last
            // looked, while the stores open.
            phase = .ready
            restoreSavedLists(labels: saved)
        }
        #if os(macOS)
        trackFrontmost()
        #endif
    }

    /// The lists as they last looked, and the accounts as last saved, for the first frame.
    private func restoreSavedLists(labels: [AccountLabel]) {
        let mirror = OrganizeMirror.load()
        if mirror?.byAccount == true { organize = OrganizeSettings(mode: .byAccount, categories: []) }
        accounts = labels.map { label in
            AccountInfo(
                id: label.id, network: label.network, name: "", title: label.title, color: label.color,
                symbol: label.symbol, categoryId: mirror?.categories[label.id], address: label.address, server: nil,
                displayName: nil, avatarUrl: nil, deviceId: nil, state: .restoring, connection: .connecting,
                capabilities: networkCapabilities(network: label.network)
            )
        }
        accountLists = Dictionary(labels.map { ($0.id, ListBox()) }, uniquingKeysWith: { first, _ in first })
        guard let snapshot = ListSnapshotStore.load(accounts: Set(labels.map(\.id))) else { return }
        let restored = SnapshotLists.restore(snapshot, categories: mirror?.categories ?? [:])
        together.assign(restored.together, isLoaded: false)
        for (id, list) in restored.accounts { accountLists[id]?.assign(list, isLoaded: false) }
        categoryLists = restored.categories.mapValues { ListBox(list: $0) }
        let photos = Dictionary(snapshot.accounts.map { ($0.account.id, $0.avatarUrl) }, uniquingKeysWith: { first, _ in first })
        accounts = accounts.map { account in
            guard let photo = photos[account.id] ?? nil else { return account }
            return account.with(avatarUrl: photo)
        }
        let conversations = snapshot.accounts.flatMap(\.conversations)
        let seed = ListState(
            revision: 0, isLoaded: false, query: .plain, together: restored.together,
            accounts: snapshot.accounts.map { AccountList(accountId: $0.account.id, isLoaded: false, list: .empty) },
            categories: []
        )
        directory = ConversationDirectory().updated(with: seed).0
        savedNeedsVerification = Set(snapshot.accounts.filter(\.needsVerification).map(\.account.id))
        isShowingSavedList = !conversations.isEmpty
    }

    #if os(macOS)
    @ObservationIgnored private var frontmostObservers: [NSObjectProtocol] = []

    /// On the Mac, Xenia is in front while it's the active app with a main window showing. A
    /// window's scene phase can't say so: closing the window ends its view without a last update,
    /// which would leave Xenia "in front" and every notification held back.
    private func trackFrontmost() {
        let names: [Notification.Name] = [
            NSApplication.didBecomeActiveNotification, NSApplication.didResignActiveNotification,
            NSWindow.didBecomeMainNotification, NSWindow.willCloseNotification,
            NSWindow.didMiniaturizeNotification, NSWindow.didDeminiaturizeNotification,
        ]
        frontmostObservers = names.map { name in
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                // A closing window still counts as shown until it's gone: look once it has.
                Task { @MainActor in self?.updateFrontmost() }
            }
        }
        Task { @MainActor [weak self] in self?.updateFrontmost() }
    }

    private func updateFrontmost() {
        let hasMainWindow = NSApp.windows.contains {
            $0.isVisible && !$0.isMiniaturized && $0.identifier?.rawValue.hasPrefix(XeniaApp.mainWindowID) == true
        }
        setActive(NSApp.isActive && hasMainWindow)
    }
    /// Opens a main window, set by the first one (SwiftUI's `openWindow` lives in views).
    @ObservationIgnored var openMainWindow: (() -> Void)?

    /// Brings Xenia forward with a main window, opening one if they're all closed: a notification
    /// clicked after closing the window must still land somewhere.
    func showMainWindow() {
        NSApp.activate()
        let hasMain = NSApp.windows.contains { $0.isVisible && $0.identifier?.rawValue.hasPrefix(XeniaApp.mainWindowID) == true }
        if !hasMain { openMainWindow?() }
    }
    #endif

    // MARK: Lifecycle

    /// Restores the saved accounts, or lands on the welcome screen. Once per process: a reopened
    /// Mac window shares the accounts that are already running.
    func start() async {
        guard !AppEnvironment.isHostingTests else { return }
        // Every caller waits for the same start: a notification action that launched the app
        // must not act before its account is back.
        if let startTask { return await startTask.value }
        let task = Task { await performStart() }
        startTask = task
        await task.value
    }

    @ObservationIgnored private var startTask: Task<Void, Never>?

    private func performStart() async {
        Task { await AttachmentMaker.removeLeftovers() }
        #if DEBUG && os(iOS)
        // `-XeniaPushSelfTest "<account id> !room:server $event"`: decodes a push exactly as the
        // notification extension does, before this app opens the stores, and shows the result.
        if let test = UserDefaults.standard.string(forKey: "XeniaPushSelfTest") {
            let parts = test.split(separator: " ").map(String.init)
            if parts.count == 3 { await PushSelfTest.run(accountID: parts[0], roomID: parts[1], eventID: parts[2]) }
        }
        #endif
        let isNewDevice = AppEnvironment.launchFlag("XeniaSimulateNewDevice")
        #if os(iOS)
        // Opening the accounts writes to the shared stores: finish before iOS suspends the app.
        let opening = UIApplication.shared.applicationState == .background ? BackgroundWork("Open accounts") : nil
        defer { opening?.end() }
        // Launched in the background (a push, Siri, a notification's action, prewarming): the
        // accounts open without syncing, and whatever needs them live asks for it.
        if UIApplication.shared.applicationState == .background, !isPaused {
            pauseSync()
            await lifecycle?.value
        }
        #endif
        await messenger.start()
        outboxObserver = OutboxObserver { [messenger] in
            Task { await messenger.sendHandedOff() }
        }
        if AppEnvironment.launchFlag("XeniaResetSession") || isNewDevice {
            // Development: this device forgets its accounts, as a new one would start.
            for account in messenger.accounts() { try? await messenger.removeAccount(accountId: account.id) }
            if isNewDevice { AppGroup.defaults.removeObject(forKey: Self.signedOutHereKey) }
        }
        // The core reports accounts as they change; this settles the first frame either way.
        apply(accounts: messenger.accounts())
        apply(organize: messenger.organizeSettings())
        // Before the welcome screen: a new device signs in to what iCloud has.
        await startCloudSync()
        if accounts.isEmpty, let credentials = AppEnvironment.devSignIn() {
            // Development and UI automation only: `-XeniaDevSignIn user:password`.
            _ = try? await addAccount(
                .matrix(server: messenger.defaultServer(), username: credentials.user, password: credentials.password),
                appearance: nil, remembers: false
            )
        }
        isSigningInFromCloud = false
        hasStarted = true
        if accounts.isEmpty { phase = .welcome }
    }

    /// The saved accounts have been opened: no accounts now means the welcome screen.
    @ObservationIgnored private(set) var hasStarted = false
    /// What the share sheet and notification replies leave for the app goes out as they say so.
    @ObservationIgnored private var outboxObserver: OutboxObserver?

    @ObservationIgnored private var isPaused = false
    @ObservationIgnored private var lifecycle: Task<Void, Never>?
    /// List states so far, so catching up can wait for the next one.
    @ObservationIgnored private var listUpdates = 0
    /// The next loaded list takes down notifications for what's been read meanwhile.
    @ObservationIgnored private var sweepsReadNotifications = true
    @ObservationIgnored private var isCatchingUp = false

    #if os(iOS)
    /// Woken in the background because something was read on another device: sync for a moment,
    /// so the notifications of what was read leave and the badge settles, then stop again.
    func catchUp() async {
        guard !isCatchingUp else { return }
        isCatchingUp = true
        sweepsReadNotifications = true
        defer {
            isCatchingUp = false
            sweepsReadNotifications = false
        }
        // iOS allows about 30 seconds in all; a launch for this push opens the accounts first.
        let started = ContinuousClock.now
        func elapsed() -> Duration { ContinuousClock.now - started }
        await start()
        guard phase == .ready else { return }
        let before = listUpdates
        let wasPaused = isPaused
        if wasPaused {
            lifecycle = Task { [previous = lifecycle, messenger] in
                await previous?.value
                await messenger.resume()
            }
            await lifecycle?.value
        }
        // The first list can come from the stores; a moment more lets the servers' arrive.
        let caughtUp = elapsed()
        while elapsed() < .seconds(22) {
            if listUpdates > before, elapsed() - caughtUp > .seconds(3) { break }
            try? await Task.sleep(for: .milliseconds(250))
        }
        // Opened meanwhile, or never stopped: sync stays as it was.
        guard wasPaused, isPaused else { return }
        pauseSync()
        await lifecycle?.value
    }

    /// Stops sync, with time from iOS to finish: suspended halfway through a write to the shared
    /// stores, Xenia would be killed.
    private func pauseSync() {
        isPaused = true
        let work = BackgroundWork("Stop sync")
        lifecycle = Task { [previous = lifecycle, messenger] in
            await previous?.value
            await messenger.pause()
            work.end()
        }
    }

    @ObservationIgnored private var awayWork: Task<Void, Never>?

    /// Siri or a notification's action needs the accounts live while Xenia is away: sync runs for
    /// a while, under a background task, and stops again before iOS suspends Xenia.
    func syncWhileAway(for duration: Duration = .seconds(20)) {
        guard isPaused || awayWork != nil else { return }
        awayWork?.cancel()
        let work = BackgroundWork("Sync while away")
        if isPaused {
            isPaused = false
            lifecycle = Task { [previous = lifecycle, messenger] in
                await previous?.value
                await messenger.resume()
            }
        }
        awayWork = Task { [weak self] in
            defer { work.end() }
            try? await Task.sleep(for: duration)
            guard !Task.isCancelled, let self else { return }
            awayWork = nil
            guard UIApplication.shared.applicationState == .background, !isPaused else { return }
            pauseSync()
            await lifecycle?.value
        }
    }
    #endif

    func setScenePhase(_ phase: ScenePhase) {
        // Keychain items can arrive after the layout that names them.
        if phase == .active { scheduleCloudApply() }
        #if os(iOS)
        setActive(phase == .active)
        if phase == .active { sweepsReadNotifications = true }
        // iPhone suspends apps in the background, so sync stops cleanly there and resumes on
        // return. Stepping aside for a moment (inactive) keeps it running. The Mac keeps syncing
        // in the background, as Messages does, so notifications arrive.
        if phase != .inactive {
            awayWork?.cancel()
            awayWork = nil
        }
        if phase == .background, !isPaused {
            pauseSync()
        } else if phase != .background, isPaused {
            // Back on screen, even with a system alert up (inactive until it's answered).
            isPaused = false
            // After any pause still stopping, so sync never ends up stopped while in front.
            lifecycle = Task { [previous = lifecycle, messenger] in
                await previous?.value
                await messenger.resume()
            }
        }
        #endif
    }

    /// Xenia is in front: the core then banners only from another conversation.
    private func setActive(_ active: Bool) {
        guard active != isActive else { return }
        isActive = active
        if active {
            activeSince = Int64(Date.now.timeIntervalSince1970 * 1000)
            // Notifications may have been allowed in Settings meanwhile, or the token changed.
            if listsLoaded { push.register() }
        }
        pushNotificationContext()
    }

    // MARK: Adding and removing accounts

    /// Adds an account and signs in to it. It's saved only once signed in, so a failure leaves
    /// nothing behind; the caller shows the error.
    @discardableResult
    func addAccount(_ credentials: AccountCredentials, appearance: AccountAppearance?, remembers: Bool = true) async throws -> AccountInfo {
        let added = try await messenger.addAccount(credentials: credentials, appearance: appearance ?? Self.appearance(for: accounts))
        apply(accounts: messenger.accounts())
        AppGroup.defaults.removeObject(forKey: Self.signedOutHereKey)
        recordAdded(added)
        if remembers { await rememberAccount(added, password: credentials.password) }
        return added
    }

    /// A new account's look: its own color, not one another account already wears.
    static func appearance(for existing: [AccountInfo]) -> AccountAppearance {
        let count = Theme.personColors.count
        let used = Set(existing.map { Int($0.color) % count })
        let color = (0..<count).first { !used.contains($0) } ?? existing.count % count
        return AccountAppearance(name: "", color: UInt32(color), symbol: "")
    }

    func signInAgain(_ id: AccountId, credentials: AccountCredentials) async throws {
        let account = try await messenger.signInAgain(accountId: id, credentials: credentials)
        apply(accounts: messenger.accounts())
        await rememberAccount(account, password: credentials.password, onlyIfKept: true)
        await unlockWithSavedRecoveryKey(account)
    }

    /// Signs the account out on its server and removes it, its stores and its files from this
    /// device. Other accounts aren't touched.
    func removeAccount(_ id: AccountId) async throws {
        let removing = account(id)
        let everywhere = removing.map(removesEverywhere) ?? false
        try await messenger.removeAccount(accountId: id)
        if let removing { await cloudRemoved(removing, everywhere: everywhere) }
        apply(accounts: messenger.accounts())
    }

    func updateAccount(_ id: AccountId, appearance: AccountAppearance) {
        guard let current = account(id) else { return }
        // Shown at once; the core's answer replaces it.
        replaceAccount(current.with(name: appearance.name, color: appearance.color, symbol: appearance.symbol))
        recordLook(current, appearance)
        run(for: id) { [messenger] in
            _ = try await messenger.updateAccount(accountId: id, appearance: appearance)
        } failed: { [weak self] in
            self?.replaceAccount(current)
        }
    }

    func reorderAccounts(_ ids: [AccountId]) {
        let order = Dictionary(ids.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        accounts.sort { (order[$0.id] ?? .max) < (order[$1.id] ?? .max) }
        recordAccountOrder()
        Task { [messenger] in await messenger.reorderAccounts(accountIds: ids) }
    }

    private func replaceAccount(_ account: AccountInfo) {
        guard let index = accounts.firstIndex(where: { $0.id == account.id }) else { return }
        accounts[index] = account
    }

    // MARK: Organizing

    func setOrganizeMode(_ mode: OrganizeMode) {
        guard organize.mode != mode else { return }
        let previous = organize
        organize = OrganizeSettings(mode: mode, categories: organize.categories)
        mirrorOrganize()
        recordMode(mode)
        Task { [messenger] in
            do {
                apply(organize: try await messenger.setOrganizeMode(mode: mode))
            } catch {
                apply(organize: previous)
                presentError(Copy.error(error))
            }
        }
    }

    func addCategory(name: String, color: UInt32, symbol: String, for account: AccountId? = nil) async throws -> XeniaCore.Category {
        let added = try await messenger.addCategory(name: name, color: color, symbol: symbol)
        apply(organize: messenger.organizeSettings())
        recordCategory(added)
        if let account { setCategory(added.id, for: account) }
        return added
    }

    func updateCategory(_ category: XeniaCore.Category) {
        let previous = organize
        organize = OrganizeSettings(mode: organize.mode, categories: organize.categories.map { $0.id == category.id ? category : $0 })
        recordCategory(category)
        Task { [messenger] in
            do {
                apply(organize: try await messenger.updateCategory(category: category))
            } catch {
                apply(organize: previous)
                presentError(Copy.error(error))
            }
        }
    }

    func removeCategory(_ id: String) {
        let previous = organize
        organize = OrganizeSettings(mode: organize.mode, categories: organize.categories.filter { $0.id != id })
        if navigation.category == id { navigation.category = nil }
        recordCategoryRemoved(id)
        Task { [messenger] in
            do {
                apply(organize: try await messenger.removeCategory(categoryId: id))
                apply(accounts: messenger.accounts())
            } catch {
                apply(organize: previous)
                presentError(Copy.error(error))
            }
        }
    }

    func reorderCategories(_ ids: [String]) {
        let previous = organize
        let order = Dictionary(ids.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        organize = OrganizeSettings(mode: organize.mode, categories: organize.categories.sorted { (order[$0.id] ?? .max) < (order[$1.id] ?? .max) })
        recordCategoryOrder(ids)
        Task { [messenger] in
            do {
                apply(organize: try await messenger.reorderCategories(categoryIds: ids))
            } catch {
                apply(organize: previous)
                presentError(Copy.error(error))
            }
        }
    }

    func setCategory(_ categoryID: String?, for accountID: AccountId) {
        guard let current = account(accountID), current.categoryId != categoryID else { return }
        replaceAccount(current.with(categoryId: categoryID))
        mirrorOrganize()
        recordCategory(categoryID, of: current)
        run(for: nil) { [messenger] in
            try await messenger.setAccountCategory(accountId: accountID, categoryId: categoryID)
        } failed: { [weak self] in
            self?.replaceAccount(current)
        }
    }

    func category(_ id: String?) -> XeniaCore.Category? {
        guard let id else { return nil }
        return organize.categories.first { $0.id == id }
    }

    func apply(organize settings: OrganizeSettings) {
        if organize != settings { organize = settings }
        let suggestions = messenger.suggestedCategories()
        if suggestedCategories != suggestions { suggestedCategories = suggestions }
        // A category that's gone can't stay chosen.
        if let chosen = navigation.category, !settings.categories.contains(where: { $0.id == chosen }) {
            navigation.category = nil
        }
        mirrorOrganize()
    }

    private func mirrorOrganize() {
        OrganizeMirror(
            byAccount: organize.mode == .byAccount,
            categories: Dictionary(accounts.compactMap { account in account.categoryId.map { (account.id, $0) } }, uniquingKeysWith: { first, _ in first })
        ).save()
    }

    // MARK: List filter

    /// Shows All, Unread or Pinned, and chats, rooms or both. The menu shows the choice at once;
    /// the core works the lists out and sends them.
    func setQuery(filter: ListFilter? = nil, kind: Scope?? = nil) {
        let next = ListQuery(filter: filter ?? query.filter, kind: kind ?? query.kind, text: query.text)
        guard next != query else { return }
        query = next
        requestedQuery = next
        Task { [messenger] in await messenger.setListQuery(query: next) }
    }

    /// The query asked for and not yet answered: lists for an earlier one don't take its place
    /// in the menu.
    @ObservationIgnored private var requestedQuery: ListQuery?

    // MARK: Drafts

    /// Keeps a draft here and, with Sync Drafts on, on your other devices.
    func saveDraft(_ ref: ConversationRef, threadRoot: String?, text: String) async {
        await messenger.saveDraft(conversation: ref, threadRoot: threadRoot, text: text)
        if draftSync?.isRunning == true, let address = account(ref.accountId)?.address {
            draftSync?.publish(account: address, room: ref.id, thread: threadRoot, text: text)
        }
    }

    /// Sync runs for the signed-in accounts with the setting on. Turning it off takes their
    /// drafts out of iCloud; each device keeps its own.
    func followDraftSync() {
        guard let draftSync else { return }
        let addresses = Set(signedInAccounts.compactMap(\.address))
        if preferences.syncDrafts, cloud.isOn, !addresses.isEmpty {
            draftSync.start(accounts: addresses)
        } else if draftSync.isRunning {
            if !preferences.syncDrafts { draftSync.removeAll() }
            draftSync.stop()
        }
    }

    /// A draft from another device: kept here, and shown in its conversation if that's open with
    /// nothing typed.
    private func receive(draft entry: DraftSync.Entry) {
        guard let account = accounts.first(where: { $0.address == entry.account }) else { return }
        let ref = ConversationRef(accountId: account.id, id: entry.room)
        Task {
            await messenger.saveDraft(conversation: ref, threadRoot: entry.thread, text: entry.text)
            NotificationCenter.default.post(name: .xeniaDraftArrived, object: nil, userInfo: [
                "conversation": ref.key, "thread": entry.thread as Any, "text": entry.text,
            ])
        }
    }

    // MARK: Events from the core

    func apply(accounts new: [AccountInfo]) {
        let old = accounts
        let removed = Set(old.map(\.id)).subtracting(new.map(\.id))
        if new != old {
            // The core learns a photo a moment after restoring; keep the saved one meanwhile.
            accounts = new.map { account in
                guard account.avatarUrl == nil, let saved = old.first(where: { $0.id == account.id })?.avatarUrl,
                      account.isRestoring else { return account }
                return account.with(avatarUrl: saved)
            }
        }
        gate.update(new)
        for account in new {
            apply(connection: account.connection, for: account.id, signedIn: account.isSignedIn)
            // Signed out from another device (a lost phone, say): it stays signed out here, even
            // with the account in iCloud Keychain.
            if account.signOutReason == .sessionRevoked {
                AppGroup.defaults.set(true, forKey: Self.signedOutHereKey)
            }
        }
        if !removed.isEmpty { forget(accounts: removed) }
        var lists = accountLists
        for account in new where lists[account.id] == nil { lists[account.id] = ListBox() }
        for id in removed { lists[id] = nil }
        if Set(lists.keys) != Set(accountLists.keys) { accountLists = lists }
        if !new.isEmpty {
            phase = .ready
        } else if hasStarted, !isSigningInFromCloud {
            phase = .welcome
        }
        if new.isEmpty, !old.isEmpty { forgetEverything() }
        // Only when accounts come or go: most reports are a connection changing.
        if Set(new.map(\.id)) != Set(old.map(\.id)) || new.map(\.isSignedIn) != old.map(\.isSignedIn)
            || new.map(\.categoryId) != old.map(\.categoryId) {
            Task { await refreshCloudState() }
            followDraftSync()
            mirrorOrganize()
        }
        pushNotificationContext()
    }

    /// Accounts that went: what was theirs goes too.
    private func forget(accounts removed: Set<AccountId>) {
        navigation.forget(accounts: removed)
        for id in removed {
            encryption[id] = nil
            devices[id] = nil
            devicesFailed.remove(id)
            blockedCounts[id] = nil
            connectionNotices[id] = nil
            noticeTasks[id]?.cancel()
            noticeTasks[id] = nil
            verifyBannerDismissed.remove(id)
            savedNeedsVerification.remove(id)
        }
        if let verification, removed.contains(verification.accountID) { self.verification = nil }
        notifier.clear(accounts: removed)
        ListSnapshotStore.forget(accounts: removed)
        var badge = BadgeLedger.load(from: AppGroup.defaults)
        badge.keep(only: Set(accounts.map(\.id)))
        badge.save(to: AppGroup.defaults)
    }

    /// Spotlight, Siri and the share sheet forget the conversations while Xenia's lock is on,
    /// and learn them again once it's off.
    func lockChanged() {
        // Before the list loads there's nothing to index again, and an empty list would read as
        // every conversation gone.
        guard AppGroup.isAppLockOn || listsLoaded else { return }
        spotlight.update(directory.ordered)
    }

    /// The last account went: back to the welcome screen with nothing of theirs left.
    private func forgetEverything() {
        push.reset()
        gate.close()
        snapshotTask?.cancel()
        ListSnapshotStore.remove()
        OrganizeMirror.remove()
        spotlight.removeAll()
        isShowingSavedList = false
        draftSync?.stop()
        directory = ConversationDirectory()
        pending = [:]
        settling = [:]
        for box in conversationBoxes.values { box.summary = nil }
        together.assign(.empty, isLoaded: false)
        categoryLists = [:]
        listsLoaded = false
        storage = nil
        query = .plain
        DeviceEditor.shared.rename = nil
        DeviceEditor.shared.signOut = nil
        DeviceEditor.shared.signOutOthers = nil
        navigation.reset()
        media.clear()
        linkPreviews.clear()
        notifier.clearAll()
    }

    private func apply(connection: ConnectionState, for id: AccountId, signedIn: Bool) {
        // A signed-out account isn't connecting; its banner says what to do instead.
        let state: ConnectionState = signedIn ? connection : .connected
        noticeTasks[id]?.cancel()
        noticeTasks[id] = nil
        let current = connectionNotices[id] ?? .connected
        if state == .connecting, current == .connected {
            noticeTasks[id] = Task { [weak self] in
                try? await Task.sleep(for: .seconds(2))
                guard !Task.isCancelled, let self, self.account(id)?.connection == .connecting else { return }
                self.connectionNotices[id] = .connecting
            }
        } else if current != state {
            connectionNotices[id] = state
        }
    }

    /// What the connection says for the accounts a list shows: the worst of them, and which
    /// account when it's only one of several.
    func connectionNotice(for source: ListSource) -> (state: ConnectionState, account: AccountInfo?)? {
        let shown = accounts(in: source)
        let troubled = shown.compactMap { account in
            connectionNotices[account.id].flatMap { $0 == .connected ? nil : (account, $0) }
        }
        guard let worst = troubled.max(by: { Self.severity($0.1) < Self.severity($1.1) }) else { return nil }
        let isEveryone = troubled.count == shown.count
        return (worst.1, isEveryone || !hasSeveralAccounts ? nil : worst.0)
    }

    private static func severity(_ state: ConnectionState) -> Int {
        switch state {
        case .connected: 0
        case .connecting: 1
        case .offline: 2
        case .error: 3
        }
    }

    /// The accounts a list draws from.
    func accounts(in source: ListSource) -> [AccountInfo] {
        switch source {
        case .together: accounts
        case .account(let id): accounts.filter { $0.id == id }
        case .category(let id): accounts.filter { $0.categoryId == id }
        }
    }

    func apply(encryption status: EncryptionStatus, account id: AccountId) {
        let wasVerified = encryption[id]?.isDeviceVerified
        let wasShowing = encryption[id].map(VerifyDeviceBanner.wouldShow) ?? savedNeedsVerification.contains(id)
        encryption[id] = status
        // Until backup is known the card keeps what the saved lists said, so nothing flickers.
        if status.backup != .checking { savedNeedsVerification.remove(id) }
        // The saved lists remember the card, so a verification here keeps it gone next launch.
        if wasShowing != VerifyDeviceBanner.wouldShow(status), status.backup != .checking { saveSnapshotSoon() }
        if wasVerified == false, status.isDeviceVerified, devices[id] != nil {
            refreshDevices(for: id)
        }
    }

    // MARK: Verification and devices

    /// Someone asked this device to verify. One at a time: a request during another waits for
    /// that one to finish (the other side can ask again).
    func apply(verificationRequest peer: VerificationPeer, account id: AccountId) {
        if let current = verification, !current.isFinished { return }
        let incoming = VerificationModel(kind: .incoming(peer), accountID: id)
        incoming.requesterName = directory.ordered.first { $0.accountId == id && $0.dmUserId == peer.userId }?.name
        verification = incoming
        Task { await incoming.start(model: self) }
    }

    /// Starts a verification and shows it.
    func verify(_ kind: VerificationModel.Kind, account id: AccountId, fromSettings: Bool = false) {
        if let current = verification, !current.isFinished { current.cancel() }
        let started = VerificationModel(kind: kind, accountID: id, fromSettings: fromSettings)
        verification = started
        Task { await started.start(model: self) }
    }

    /// Reloads an account's device list. Calls while one is loading ask for one more pass
    /// afterwards, so the list always ends on the newest answer and never on a stale one.
    func refreshDevices(for id: AccountId) {
        guard !refreshingDevices.contains(id) else {
            devicesNeedRefresh.insert(id)
            return
        }
        guard let matrix = matrix(id) else { return }
        refreshingDevices.insert(id)
        Task {
            defer { refreshingDevices.remove(id) }
            repeat {
                devicesNeedRefresh.remove(id)
                do {
                    devices[id] = try await matrix.sessions()
                    devicesFailed.remove(id)
                } catch {
                    if devices[id] == nil { devicesFailed.insert(id) }
                }
            } while devicesNeedRefresh.contains(id)
        }
    }

    @ObservationIgnored private var refreshingDevices: Set<AccountId> = []
    @ObservationIgnored private var devicesNeedRefresh: Set<AccountId> = []

    func refreshNotificationPermission() async {
        notificationPermission = SettingsCopy.permission(await notifier.authorizationStatus())
    }

    func refreshStorage() async {
        storage = await messenger.storageUsage()
    }

    func removeDevice(_ deviceID: String, for id: AccountId) {
        devices[id]?.removeAll { $0.deviceId == deviceID }
    }

    // MARK: Lists from the core

    func apply(lists update: ListUpdate) {
        let state = update.state
        // The saved lists stay until the live ones have caught up, so they never shrink to the
        // first few conversations and grow back.
        if isShowingSavedList {
            guard state.isLoaded || update.directory.byRef.count >= directory.byRef.count else { return }
            isShowingSavedList = false
        }
        let firstLoad = state.isLoaded && !listsLoaded
        animatesListChanges = listsLoaded && state.isLoaded && update.changes.changed.count <= 2
            && update.changes.removed.count <= 1
        directory = update.directory
        for ref in update.changes.changed.union(update.changes.removed) {
            if let box = conversationBoxes[ref] { box.summary = directory.byRef[ref] }
        }
        settlePending()
        // Read here or on another device: their notifications leave Notification Center.
        if !update.changes.nowRead.isEmpty { notifier.clear(refs: update.changes.nowRead) }
        if state.isLoaded { notifier.removePlaceholdersSoon() }
        together.assign(state.together, isLoaded: state.isLoaded)
        for list in state.accounts {
            accountLists[list.accountId]?.assign(list.list, isLoaded: list.isLoaded)
        }
        var categories = categoryLists
        for list in state.categories {
            if let box = categories[list.categoryId] {
                box.assign(list.list, isLoaded: state.isLoaded)
            } else {
                categories[list.categoryId] = ListBox(list: list.list, isLoaded: state.isLoaded)
            }
        }
        let shownCategories = Set(state.categories.map(\.categoryId))
        categories = categories.filter { shownCategories.contains($0.key) }
        if Set(categories.keys) != Set(categoryLists.keys) { categoryLists = categories }
        if requestedQuery == state.query { requestedQuery = nil }
        if query != state.query, requestedQuery == nil { query = state.query }
        if listsLoaded != state.isLoaded { listsLoaded = state.isLoaded }
        updateBadge(state)
        listUpdates += 1
        // Back from the background, or woken to catch up: notifications that arrived meanwhile
        // for conversations read on another device leave too.
        if state.isLoaded, sweepsReadNotifications {
            sweepsReadNotifications = isCatchingUp
            notifier.clearRead(in: directory.ordered)
        }
        if state.isLoaded {
            saveSnapshotSoon()
            spotlight.update(directory.ordered)
        }
        if firstLoad {
            Task {
                await notifier.requestAuthorizationIfNeeded()
                push.register()
            }
            #if DEBUG
            // Development and screenshots: `-XeniaOpenRoom "Coffee Chat"` opens it once loaded.
            if let name = UserDefaults.standard.string(forKey: "XeniaOpenRoom"),
               let summary = directory.ordered.first(where: { $0.name == name || $0.id == name }) {
                navigation.open(summary.ref)
            }
            #endif
        }
    }

    /// The badge counts every account's unread conversations. With several accounts each
    /// account's count is also kept apart, for the notification extension to update one of them.
    private func updateBadge(_ state: ListState) {
        notifier.updateBadge(Int(state.together.unread.total))
        var ledger = BadgeLedger()
        for list in state.accounts { ledger.set(Int(list.list.unread.total), for: list.accountId) }
        ledger.save(to: AppGroup.defaults)
    }

    @ObservationIgnored private var snapshotTask: Task<Void, Never>?

    /// Saves the lists a moment after they settle, not on every change.
    private func saveSnapshotSoon() {
        snapshotTask?.cancel()
        snapshotTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            guard let self, !Task.isCancelled, phase == .ready, listsLoaded else { return }
            let needsVerification = Set(signedInAccounts.filter { account in
                encryption[account.id].map(VerifyDeviceBanner.wouldShow) ?? savedNeedsVerification.contains(account.id)
            }.map(\.id))
            let snapshot = await ListSnapshotStore.make(directory, accounts: accounts, needsVerification: needsVerification)
            guard !Task.isCancelled else { return }
            ListSnapshotStore.save(snapshot)
        }
    }

    func apply(incoming message: IncomingMessage) {
        // Back in front on iPhone, the catch-up sync finds messages that arrived while Xenia was
        // away; their pushes already showed, so only newer ones get a banner from here.
        if push.isRegistered, message.timestampMs < activeSince {
            return
        }
        #if os(macOS)
        // Xenia keeps running in the background on the Mac, where a push may show it first.
        let pushMayShow = push.isRegistered && !isActive
        #else
        let pushMayShow = false
        #endif
        notifier.post(message, preferences: preferences, unlessPushed: pushMayShow)
    }

    /// When Xenia last came to the front, in ms since 1970. It starts in front, so messages the
    /// first sync finds from before launch (their pushes already showed) don't banner again.
    @ObservationIgnored private var activeSince = Int64(Date.now.timeIntervalSince1970 * 1000)

    func presentError(_ message: String) {
        errorMessage = message
    }

    /// Runs an action on an account once it's back, saying what went wrong if it fails.
    /// `failed` undoes what was shown before the core answered.
    func run(
        for account: AccountId?,
        _ work: @escaping @MainActor () async throws -> Void,
        failed: (@MainActor () -> Void)? = nil
    ) {
        Task {
            do {
                await gate.wait(for: account)
                // Signed out or removed meanwhile: dropped, never run on another account.
                if let account, !gate.isOpen(account) {
                    failed?()
                    return
                }
                try await work()
            } catch {
                failed?()
                presentError(Copy.error(error))
            }
        }
    }

    // MARK: Settings that reach the core

    private func applyPreferences() {
        messenger.setSendReadReceipts(enabled: preferences.sendReadReceipts)
        messenger.setShowMembershipChanges(show: preferences.showMembershipChanges)
        pushNotificationContext()
        followDraftSync()
    }

    func pushNotificationContext() {
        messenger.setNotificationContext(context: NotificationContext(
            isActive: isActive,
            openConversation: navigation.openConversation,
            roomsNotifyForAll: preferences.roomsNotifyForAll
        ))
    }
}

extension AccountInfo {
    /// A copy with some of what the person chooses changed, shown before the core confirms it.
    func with(
        name: String? = nil, color: UInt32? = nil, symbol: String? = nil, categoryId: String?? = nil, avatarUrl: String?? = nil
    ) -> AccountInfo {
        let newName = name ?? self.name
        let trimmed = newName.trimmingCharacters(in: .whitespaces)
        let newTitle = name == nil ? title : trimmed.isEmpty ? (displayName ?? address ?? title) : trimmed
        return AccountInfo(
            id: id, network: network, name: newName,
            title: newTitle,
            color: color ?? self.color, symbol: symbol ?? self.symbol, categoryId: categoryId ?? self.categoryId,
            address: address, server: server, displayName: displayName, avatarUrl: avatarUrl ?? self.avatarUrl,
            deviceId: deviceId, state: state, connection: connection, capabilities: capabilities
        )
    }
}

extension Notification.Name {
    /// A draft came from another device: `conversation` (a `ConversationRef.key`), `thread`
    /// (optional) and `text`.
    static let xeniaDraftArrived = Notification.Name("xenia.draftArrived")
}
