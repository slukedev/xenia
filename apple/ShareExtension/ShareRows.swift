import ImageIO
import SwiftUI
import XeniaCore

/// A conversation to send to: its face, its name, and on a device with several accounts, which
/// one it's in. A check marks the chosen one.
struct ShareTargetRow: View {
    let target: ShareTarget
    let model: ShareModel
    let isSelected: Bool
    let action: () -> Void

    @Environment(\.displayScale) private var scale

    var body: some View {
        Button(action: action) {
            HStack(spacing: Theme.Spacing.m) {
                ShareAvatar(target: target, image: target.avatarUrl.flatMap { model.avatars[$0] }, size: Theme.Metrics.memberAvatar)
                VStack(alignment: .leading, spacing: 1) {
                    Text(target.name)
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    if let account = model.account(of: target) {
                        Text(account.title.isEmpty ? account.address ?? "" : account.title)
                            .font(.caption)
                            .foregroundStyle(Theme.personColors[Int(account.color) % Theme.personColors.count])
                            .lineLimit(1)
                    }
                }
                Spacer(minLength: 0)
                if isSelected {
                    Image(systemName: "checkmark")
                        .fontWeight(.semibold)
                        .foregroundStyle(.tint)
                        .transition(.scale(scale: 0.5).combined(with: .opacity))
                }
            }
            .contentShape(.rect)
            .animation(Theme.Motion.flip, value: isSelected)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(ShareCopy.sendTo(target.name)))
        .accessibilityValue(Text(model.account(of: target)?.title ?? ""))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        // Photos load once the accounts are open, after the cached list has shown.
        .task(id: model.isLive ? target.avatarUrl : nil) {
            await model.avatar(for: target, pixels: Int(Theme.Metrics.memberAvatar * scale))
        }
    }
}

/// A person's or room's photo, or their initials: people round, rooms rounded squares, as in
/// the app.
private struct ShareAvatar: View {
    let target: ShareTarget
    let image: PlatformImage?
    let size: CGFloat

    var body: some View {
        ZStack {
            Rectangle().fill(target.isDirect ? AnyShapeStyle(Color.monogram) : AnyShapeStyle(Color.person(target.avatarSeed).gradient))
            if let image {
                Image(platformImage: image)
                    .resizable()
                    .scaledToFill()
            } else {
                Text(initials(name: target.name))
                    .font(.system(size: size * (target.isDirect ? 0.4 : 0.38), weight: .semibold, design: .rounded))
                    .foregroundStyle(.white)
                    .minimumScaleFactor(0.5)
                    .lineLimit(1)
                    .padding(size * 0.1)
            }
        }
        .frame(width: size, height: size)
        .clipShape(target.isDirect ? AnyShape(Circle()) : AnyShape(RoundedRectangle(cornerRadius: size * 0.25, style: .continuous)))
        .accessibilityHidden(true)
    }
}

/// What's being shared, filling its card. A single link or text reads as a row (icon, title,
/// address), as links look in the app; photos, videos and files as tiles. Every shape is
/// concentric with the card around it, so the insets and corners stay even at any size.
struct SharedPreview: View {
    let content: SharedContent?

    #if os(macOS)
    static let side: CGFloat = 56
    #else
    static let side: CGFloat = 72
    #endif
    /// Between the card's edge and what's in it.
    static let inset: CGFloat = 8

    var body: some View {
        Group {
            if let content {
                if content.pieces.count == 1, let piece = content.pieces.first, !piece.isFile {
                    LinkRow(piece: piece, title: content.title)
                } else {
                    ScrollView(.horizontal) {
                        HStack(spacing: Theme.Spacing.s) {
                            ForEach(content.pieces) { piece in
                                Tile(piece: piece, side: Self.side)
                            }
                        }
                    }
                    .scrollIndicators(.hidden)
                    .scrollClipDisabled()
                }
            } else {
                ConcentricRectangle(corners: .concentric(minimum: 10), isUniform: true)
                    .fill(.fill.tertiary)
                    .frame(height: Self.side)
                    .overlay { ProgressView().controlSize(.small) }
            }
        }
        .padding(Self.inset)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(Text(ShareCopy.items(content?.pieces.count ?? 0)))
    }
}

private extension SharedContent.Piece {
    var isFile: Bool {
        if case .file = self { true } else { false }
    }
}

/// A link (or text) as one full-width row: a symbol on a rounded tile, the page's title, and the
/// site's address.
private struct LinkRow: View {
    let piece: SharedContent.Piece
    let title: String?

    @ScaledMetric(relativeTo: .body) private var iconSide: CGFloat = 44

    var body: some View {
        HStack(spacing: Theme.Spacing.m) {
            Image(systemName: symbol)
                .font(.title3)
                .foregroundStyle(.secondary)
                .frame(width: iconSide, height: iconSide)
                .background(.fill.secondary, in: ConcentricRectangle(corners: .concentric(minimum: 8), isUniform: true))
            VStack(alignment: .leading, spacing: 2) {
                Text(headline)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(2)
                if let detail {
                    Text(detail)
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 0)
        }
        .padding(Theme.Spacing.s)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.fill.tertiary, in: ConcentricRectangle(corners: .concentric(minimum: 10), isUniform: true))
    }

    private var symbol: String {
        if case .link = piece { "safari" } else { "text.alignleft" }
    }

    private var host: String? {
        guard case .link(let url) = piece else { return nil }
        let host = url.host() ?? url.absoluteString
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }

    private var headline: String {
        switch piece {
        case .link(let url): title ?? host ?? url.absoluteString
        case .text(let text): text
        case .file(let attachment, _): attachment.filename
        }
    }

    /// The address under a title; nothing when the address is already the headline.
    private var detail: String? {
        guard let host, title != nil else { return nil }
        return host
    }
}

private struct Tile: View {
    let piece: SharedContent.Piece
    let side: CGFloat

    @Environment(\.displayScale) private var scale
    @State private var thumbnail: CGImage?

    var body: some View {
        switch piece {
        case .text(let text):
            card(symbol: "text.alignleft", text: text)
        case .link(let url):
            card(symbol: "link", text: url.host() ?? url.absoluteString)
        case .file(let attachment, let kind):
            ZStack {
                ConcentricRectangle(corners: .concentric(minimum: 10), isUniform: true).fill(.fill.tertiary)
                if let thumbnail {
                    Image(decorative: thumbnail, scale: scale)
                        .resizable()
                        .scaledToFill()
                } else if kind == .file {
                    VStack(spacing: Theme.Spacing.xs) {
                        Image(systemName: "doc.fill")
                            .font(.title2)
                            .foregroundStyle(.secondary)
                        Text(attachment.filename)
                            .font(.caption2)
                            .lineLimit(2)
                            .multilineTextAlignment(.center)
                    }
                    .padding(Theme.Spacing.xs)
                }
                if kind == .video {
                    Image(systemName: "play.fill")
                        .font(.title3)
                        .foregroundStyle(.white)
                        .shadow(radius: 2)
                }
            }
            .frame(width: side, height: side)
            .clipShape(ConcentricRectangle(corners: .concentric(minimum: 10), isUniform: true))
            .task(id: attachment.path) {
                guard kind != .file else { return }
                let source = kind == .video ? attachment.thumbnailPath : attachment.path
                guard let source else { return }
                thumbnail = await Self.thumbnail(of: source, pixels: side * scale)
            }
        }
    }

    private func card(symbol: String, text: String) -> some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.xs) {
            Image(systemName: symbol)
                .foregroundStyle(.secondary)
            Text(text)
                .font(.caption2)
                .lineLimit(3)
        }
        .padding(Theme.Spacing.s)
        .frame(width: side * 2, height: side, alignment: .topLeading)
        .background(.fill.tertiary, in: ConcentricRectangle(corners: .concentric(minimum: 10), isUniform: true))
    }

    /// A small picture of a photo, read without decoding the whole of it.
    @concurrent
    private static func thumbnail(of path: String, pixels: CGFloat) async -> CGImage? {
        guard let source = CGImageSourceCreateWithURL(URL(filePath: path) as CFURL, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: pixels,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }
}
