import Foundation
import SwiftUI
import Testing
@testable import Xenia

/// My bubbles' fill and the ink on it, for every color an account or Settings can choose.
@MainActor
struct BubblePaletteTests {
    nonisolated struct Look: CustomTestStringConvertible, Sendable {
        let dark: Bool
        let increasedContrast: Bool
        var target: Float { increasedContrast ? 7 : 4.5 }
        var testDescription: String { (dark ? "dark" : "light") + (increasedContrast ? ", Increase Contrast" : "") }
    }

    nonisolated static let looks = [false, true].flatMap { dark in [false, true].map { Look(dark: dark, increasedContrast: $0) } }

    @Test("Text on every bubble color reads at 4.5:1, or 7:1 with Increase Contrast", arguments: looks)
    func legible(look: Look) {
        for index in Theme.personColors.indices {
            let palette = BubblePalette(tint: BubblePalette.tint(index: index), dark: look.dark, increasedContrast: look.increasedContrast)
            #expect(palette.contrast >= look.target, "\(AccountsCopy.colorName(index)) reads at \(palette.contrast):1")
        }
    }

    @Test("Text is white on every color, in light and Dark Mode", arguments: looks)
    func inkIsWhite(look: Look) {
        for index in Theme.personColors.indices {
            let palette = BubblePalette(tint: BubblePalette.tint(index: index), dark: look.dark, increasedContrast: look.increasedContrast)
            #expect(palette.ink == BubblePalette.lightInk)
        }
    }

    @Test("A fill white already reads on is kept as it is")
    func passingFillUnchanged() {
        let navy = Color.Resolved(red: 0.1, green: 0.15, blue: 0.45)
        #expect(BubblePalette(base: navy, increasedContrast: false).fill == navy)
    }

    @Test("A fill too bright for white darkens only as far as it must, keeping its hue", arguments: [false, true])
    func darkensJustEnough(increasedContrast: Bool) {
        let orange = Color.Resolved(red: 1, green: 0.58, blue: 0)
        let palette = BubblePalette(base: orange, increasedContrast: increasedContrast)
        let target: Float = increasedContrast ? 7 : 4.5
        #expect(palette.contrast >= target)
        #expect(palette.contrast < target + 0.1)
        let ratio = palette.fill.linearGreen / palette.fill.linearRed
        #expect(abs(ratio - orange.linearGreen / orange.linearRed) < 0.001)
    }

    @Test("Blue is Messages blue, the bubbles' color before this setting existed")
    func blueIsMessagesBlue() {
        #expect(BubblePalette.tint(index: Preferences.defaultBubbleColor) == .ownBubble)
    }
}

/// Which color a conversation's bubbles take, from Settings and its account.
@MainActor
struct BubbleColorChoiceTests {
    let suiteName = "xenia.tests.\(UUID().uuidString)"
    let preferences: Preferences

    init() throws {
        preferences = Preferences(defaults: try #require(UserDefaults(suiteName: suiteName)), legacy: nil)
    }

    private func cleanUp() {
        UserDefaults.standard.removePersistentDomain(forName: suiteName)
    }

    @Test("Bubbles match the account until turned off, then all wear the chosen color, blue at first")
    func matchesThenChosen() {
        defer { cleanUp() }
        #expect(preferences.bubblesMatchAccount)
        #expect(BubblePalette.tint(accountColor: 0, preferences: preferences) == Theme.personColors[0])
        #expect(BubblePalette.tint(accountColor: 3, preferences: preferences) == Theme.personColors[3])

        preferences.bubblesMatchAccount = false
        #expect(BubblePalette.tint(accountColor: 0, preferences: preferences) == .ownBubble)
        preferences.bubbleColor = 1
        #expect(BubblePalette.tint(accountColor: 0, preferences: preferences) == Theme.personColors[1])
        #expect(BubblePalette.tint(accountColor: 3, preferences: preferences) == Theme.personColors[1])
    }

    @Test("A conversation whose account isn't known yet wears blue")
    func unknownAccount() {
        defer { cleanUp() }
        #expect(BubblePalette.tint(accountColor: nil, preferences: preferences) == .ownBubble)
    }

    @Test("A stored color outside the palette falls back to blue")
    func invalidStoredColor() throws {
        defer { cleanUp() }
        let defaults = try #require(UserDefaults(suiteName: suiteName))
        defaults.set(42, forKey: "xenia.pref.bubbleColor")
        #expect(Preferences(defaults: defaults, legacy: nil).bubbleColor == Preferences.defaultBubbleColor)
    }
}
