import Foundation
import Testing
import XeniaCore
@testable import Xenia

/// The saved lists and share targets, in a folder of their own: tests never touch the app's files.
struct ListSnapshotStoreTests {
    private static let work = "11111111-1111-1111-1111-111111111111"
    private static let home = "22222222-2222-2222-2222-222222222222"

    private let folder: URL
    private let files: ListSnapshotFiles

    init() throws {
        folder = URL.temporaryDirectory.appending(path: "ListSnapshotStoreTests-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        files = ListSnapshotFiles(folder: folder, shareTargets: folder.appending(path: "share-targets.json"))
    }

    private static func snapshot(_ ids: [AccountId]) -> ListSnapshot {
        ListSnapshot(accounts: ids.map { id in
            SnapshotAccount(
                account: AccountLabel(id: id, network: .matrix, title: id, color: 0, symbol: "", address: nil),
                avatarUrl: nil, conversations: [], needsVerification: false
            )
        })
    }

    private var savedTargets: ShareTargetCache.Saved? { ShareTargetCache.load(from: files.shareTargets) }

    @Test("A save still on its way when the last account goes never brings the lists back")
    func removeWins() async {
        let write = files.save(Self.snapshot([Self.work]))
        files.remove()
        await write.value
        #expect(files.load(accounts: [Self.work]) == nil)
        #expect(savedTargets == nil)
        try? FileManager.default.removeItem(at: folder)
    }

    @Test("A removed account leaves the saved lists and the share targets, even from a save already on its way")
    func forgetsAccount() async throws {
        await files.save(Self.snapshot([Self.work, Self.home])).value
        let write = files.save(Self.snapshot([Self.work, Self.home]))
        let forget = files.forget(accounts: [Self.home])
        await write.value
        await forget.value
        let loaded = try #require(files.load(accounts: [Self.work, Self.home]))
        #expect(loaded.accounts.map(\.account.id) == [Self.work])
        #expect(savedTargets?.accounts.map(\.id) == [Self.work])
        // Saves after the forget land as usual.
        await files.save(Self.snapshot([Self.work])).value
        #expect(files.load(accounts: [Self.work]) != nil)
        try? FileManager.default.removeItem(at: folder)
    }
}
