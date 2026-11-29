import Foundation
import Testing
@testable import Xenia

/// Settings in defaults suites of their own, removed afterwards: tests never touch the app's.
struct PreferencesTests {
    let suites = [UUID().uuidString, UUID().uuidString].map { "xenia.tests.\($0)" }
    let defaults: UserDefaults
    let legacy: UserDefaults

    init() throws {
        defaults = try #require(UserDefaults(suiteName: suites[0]))
        legacy = try #require(UserDefaults(suiteName: suites[1]))
    }

    private func cleanUp() {
        suites.forEach { UserDefaults.standard.removePersistentDomain(forName: $0) }
    }

    @Test("Settings from before the shared defaults carry over once, without overwriting newer ones")
    func migration() {
        defer { cleanUp() }
        legacy.set(false, forKey: "xenia.pref.sounds")
        legacy.set(false, forKey: "xenia.pref.showPreviews")
        defaults.set(true, forKey: "xenia.pref.showPreviews")

        let preferences = Preferences(defaults: defaults, legacy: legacy)
        #expect(preferences.sounds == false)
        #expect(preferences.showPreviews == true)

        // Once moved, the old store is no longer read.
        legacy.set(false, forKey: "xenia.pref.sendReadReceipts")
        #expect(Preferences(defaults: defaults, legacy: legacy).sendReadReceipts == true)
    }

    @Test("A conversation shows Mentions and not Threads until the person chooses otherwise, and keeps the choice")
    func headerButtons() {
        defer { cleanUp() }
        let fresh = Preferences(defaults: defaults, legacy: nil)
        #expect(fresh.showsThreadsButton == false)
        #expect(fresh.showsMentionsButton == false)

        fresh.showsThreadsButton = true
        fresh.showsMentionsButton = true
        let again = Preferences(defaults: defaults, legacy: nil)
        #expect(again.showsThreadsButton == true)
        #expect(again.showsMentionsButton == true)
    }
}
