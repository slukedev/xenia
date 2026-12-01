import XeniaCore
import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// My bubbles' colors in one conversation: the fill, and the ink for everything drawn on it
/// (text, links, the reply quote, a file's icon). Worked out once per conversation and look.
nonisolated struct BubblePalette: Hashable, Sendable {
    let fill: Color.Resolved
    let ink: Color.Resolved

    var fillColor: Color { Color(fill) }
    var inkColor: Color { Color(ink) }
    /// Behind a quote or an icon inside the bubble.
    var wash: Color { inkColor.opacity(0.18) }

    static let lightInk = Color.Resolved(red: 1, green: 1, blue: 1)

    /// Messages blue, white text, in light mode: what rows draw before they know their conversation.
    static let standard = BubblePalette(base: Color.Resolved(red: 0, green: 0.478, blue: 1), increasedContrast: false)

    /// Text is white on every color, in light and Dark Mode, and reads at 4.5:1 (7:1 with Increase
    /// Contrast): a fill too bright for it darkens just enough.
    init(base: Color.Resolved, increasedContrast: Bool) {
        let target: Float = increasedContrast ? 7 : 4.5
        let inkLuminance = Self.luminance(Self.lightInk)
        let luminance = Self.luminance(base)
        ink = Self.lightInk
        guard Self.contrast(luminance, inkLuminance) < target else {
            fill = base
            return
        }
        // Scaling linear light scales luminance by the same amount, so the hue holds.
        let scale = ((inkLuminance + 0.05) / target - 0.05) / luminance * 0.995
        fill = Color.Resolved(
            colorSpace: .sRGBLinear,
            red: base.linearRed * scale, green: base.linearGreen * scale, blue: base.linearBlue * scale
        )
    }

    static func luminance(_ color: Color.Resolved) -> Float {
        0.2126 * color.linearRed + 0.7152 * color.linearGreen + 0.0722 * color.linearBlue
    }

    static func contrast(_ a: Float, _ b: Float) -> Float {
        (max(a, b) + 0.05) / (min(a, b) + 0.05)
    }

    /// The text's contrast against the fill, as WCAG measures it.
    var contrast: Float { Self.contrast(Self.luminance(fill), Self.luminance(ink)) }
}

extension BubblePalette {
    /// My bubbles in a conversation of `account`, in the look it's drawn in.
    @MainActor
    static func of(_ account: AccountId, in model: AppModel, dark: Bool, increasedContrast: Bool) -> BubblePalette {
        BubblePalette(
            tint: tint(accountColor: model.account(account)?.color, preferences: model.preferences),
            dark: dark,
            increasedContrast: increasedContrast
        )
    }

    /// My bubbles' color in a conversation: its account's, or the one chosen in Settings. Blue is
    /// Messages blue rather than the system's.
    @MainActor
    static func tint(accountColor: UInt32?, preferences: Preferences) -> Color {
        let index = preferences.bubblesMatchAccount ? accountColor.map(Int.init) : preferences.bubbleColor
        return tint(index: index ?? Preferences.defaultBubbleColor)
    }

    @MainActor
    static func tint(index: Int) -> Color {
        let color = Theme.personColors[index % Theme.personColors.count]
        return color == .blue ? .ownBubble : color
    }

    /// `tint` as it draws in light or dark, with or without Increase Contrast.
    init(tint: Color, dark: Bool, increasedContrast: Bool) {
        self.init(base: Self.resolve(tint, dark: dark, increasedContrast: increasedContrast), increasedContrast: increasedContrast)
    }

    private static func resolve(_ color: Color, dark: Bool, increasedContrast: Bool) -> Color.Resolved {
        var red: CGFloat = 0, green: CGFloat = 0, blue: CGFloat = 0, alpha: CGFloat = 0
        #if os(macOS)
        let name: NSAppearance.Name = switch (dark, increasedContrast) {
        case (false, false): .aqua
        case (true, false): .darkAqua
        case (false, true): .accessibilityHighContrastAqua
        case (true, true): .accessibilityHighContrastDarkAqua
        }
        (NSAppearance(named: name) ?? NSAppearance.currentDrawing()).performAsCurrentDrawingAppearance {
            let resolved = NSColor(color).usingColorSpace(.sRGB) ?? NSColor(srgbRed: 0, green: 0.478, blue: 1, alpha: 1)
            resolved.getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        }
        #else
        let traits = UITraitCollection { traits in
            traits.userInterfaceStyle = dark ? .dark : .light
            traits.accessibilityContrast = increasedContrast ? .high : .normal
        }
        UIColor(color).resolvedColor(with: traits).getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        #endif
        return Color.Resolved(red: Float(red), green: Float(green), blue: Float(blue))
    }
}

#if DEBUG
/// My bubbles in three accounts' colors, with a link and a quoted reply, beside a received one.
private struct BubblePalettePreview: View {
    var tints: [Color] = [.red, .orange, .teal]

    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var colorSchemeContrast

    var body: some View {
        ScrollView {
            VStack(spacing: Theme.Spacing.l) {
                ForEach(tints.indices, id: \.self) { index in
                    let palette = BubblePalette(tint: tints[index], dark: colorScheme == .dark, increasedContrast: colorSchemeContrast == .increased)
                    VStack(alignment: .trailing, spacing: 3) {
                        TextBubble(message: Self.message("Running late, see you at 7", isOwn: false, last: true)) {
                            Text("Running late, see you at 7")
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        TextBubble(message: Self.message("On my way", reply: true)) {
                            RichTextView(blocks: [.paragraph(spans: [Self.span("On my way, "), Self.span("maps.apple.com", link: "https://maps.apple.com")])], isOwn: true)
                        }
                        TextBubble(message: Self.message("Bring chalk", last: true)) {
                            Text("Bring chalk")
                        }
                    }
                    .environment(\.conversationContext, ConversationContext(ownBubble: palette))
                }
            }
            .padding(Theme.Metrics.pageMargin)
        }
        .background(Color.conversationBackground)
    }

    private static func span(_ text: String, link: String? = nil) -> RichSpan {
        RichSpan(text: text, bold: false, italic: false, strike: false, code: false, link: link, linkMismatch: false, mention: nil)
    }

    private static func message(_ text: String, isOwn: Bool = true, last: Bool = false, reply: Bool = false) -> TimelineMessage {
        let quoted = ReplyPreview(eventId: "$q", senderId: "@sam:localhost", senderName: "Sam Reyes", isOwn: false, body: .text(text: "Running late, see you at 7"), state: .ready)
        return TimelineMessage(
            id: UUID().uuidString, eventId: nil, senderId: "@me:localhost", senderName: "Me", senderAvatarUrl: nil,
            isOwn: isOwn, timestampMs: 0, content: .text(blocks: [], plain: text, kind: .normal, isJumbo: false),
            isEdited: false, mentionsMe: false, sendState: .sent, senderTrust: .notApplicable, reactions: [], reply: reply ? quoted : nil,
            thread: nil, readBy: [], canEdit: false, canReply: true, canForward: true, canRedact: false, isPinned: false,
            run: RunPosition(isFirst: true, isLast: last), showSender: false, delivery: nil, seen: nil, isHighlighted: false
        )
    }
}

#Preview("Account Colors") { BubblePalettePreview() }
#Preview("Account Colors, Dark") { BubblePalettePreview().preferredColorScheme(.dark) }
#Preview("Every Color") { BubblePalettePreview(tints: Theme.personColors.indices.map(BubblePalette.tint(index:))) }
#Preview("Every Color, Dark") {
    BubblePalettePreview(tints: Theme.personColors.indices.map(BubblePalette.tint(index:))).preferredColorScheme(.dark)
}
#Preview("Account Colors, AX5") { BubblePalettePreview().dynamicTypeSize(.accessibility5) }
#endif
