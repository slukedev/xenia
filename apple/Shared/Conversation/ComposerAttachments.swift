import SwiftUI

/// The photos and files waiting in the message field, in a row above the words, as Messages
/// shows them: photos and videos as pictures, anything else (or anything the server won't take)
/// as a card with its name and size. Each has a way out.
struct ComposerAttachments: View {
    let staged: StagedAttachments

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ScrollView(.horizontal) {
            HStack(spacing: Theme.Spacing.s) {
                ForEach(staged.items) { item in
                    StagedTile(item: item, tooLarge: staged.isTooLarge(item) ? staged.limit : nil) {
                        staged.remove(item.id)
                    }
                    .transition(reduceMotion ? .opacity : .scale(scale: 0.85).combined(with: .opacity))
                }
            }
            .padding(Theme.Spacing.s)
        }
        .scrollIndicators(.hidden)
        .scrollClipDisabled()
        .animation(reduceMotion ? .easeOut(duration: 0.15) : Theme.Motion.flip, value: staged.items.map(\.id))
    }
}

private struct StagedTile: View {
    let item: StagedAttachments.Item
    /// The server's limit, when this is over it.
    let tooLarge: UInt64?
    let remove: () -> Void

    var body: some View {
        Group {
            if isPicture {
                picture
            } else {
                card
            }
        }
        .frame(height: Self.height)
        .clipShape(.rect(cornerRadius: Self.radius, style: .continuous))
        .overlay(alignment: .topTrailing) { removeButton }
        .animation(Theme.Motion.contentFade, value: item.thumbnail != nil)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(accessibilityLabel))
        .accessibilityAction(named: Text(ComposerCopy.remove), remove)
        #if os(macOS)
        .contextMenu {
            Button(ComposerCopy.remove, systemImage: "xmark", action: remove)
        }
        #endif
    }

    /// Shown as itself: a photo or video that's readable and within the limit.
    private var isPicture: Bool {
        item.kind != .file && !item.failed && tooLarge == nil
    }

    private var picture: some View {
        ZStack {
            Rectangle().fill(.fill.tertiary)
            if let thumbnail = item.thumbnail {
                Image(decorative: thumbnail, scale: 1)
                    .resizable()
                    .scaledToFill()
                    .transition(.opacity)
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .frame(width: pictureWidth, height: Self.height)
        .clipped()
        .overlay(alignment: .bottomLeading) {
            if item.kind == .video {
                Image(systemName: "play.fill")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.white)
                    .shadow(color: .black.opacity(0.4), radius: 2)
                    .padding(Theme.Spacing.s)
            }
        }
    }

    /// As wide as the photo is, within reason: a panorama doesn't take the whole row.
    private var pictureWidth: CGFloat {
        guard let thumbnail = item.thumbnail, thumbnail.height > 0 else { return Self.height }
        let aspect = CGFloat(thumbnail.width) / CGFloat(thumbnail.height)
        return Self.height * min(max(aspect, 0.75), 1.5)
    }

    private var card: some View {
        HStack(spacing: Theme.Spacing.s) {
            Group {
                if let thumbnail = item.thumbnail {
                    Image(decorative: thumbnail, scale: 1)
                        .resizable()
                        .scaledToFit()
                } else if item.isReady || item.failed {
                    Image(systemName: "doc").font(.title2).foregroundStyle(.secondary)
                } else {
                    ProgressView().controlSize(.small)
                }
            }
            .frame(width: Self.icon, height: Self.icon)
            VStack(alignment: .leading, spacing: Theme.Spacing.xxs) {
                Text(item.name)
                    .font(.subheadline.weight(.medium))
                    .lineLimit(2)
                    .truncationMode(.middle)
                if let detail {
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(tooLarge != nil || item.failed ? AnyShapeStyle(.red) : AnyShapeStyle(.secondary))
                        .lineLimit(2)
                }
            }
            // Clear of the remove button in the corner.
            .padding(.trailing, Theme.Spacing.l)
            Spacer(minLength: 0)
        }
        .padding(.leading, Theme.Spacing.s)
        .frame(width: Self.cardWidth)
        .frame(maxHeight: .infinity)
        .background(.fill.tertiary)
    }

    private var detail: String? {
        if item.failed { return ComposerCopy.unreadable }
        if let tooLarge { return ComposerCopy.overLimit(tooLarge) }
        return item.size.map(ComposerCopy.size)
    }

    private var removeButton: some View {
        Button(action: remove) {
            Image(systemName: "xmark.circle.fill")
                .font(.system(size: Self.removeGlyph))
                .symbolRenderingMode(.palette)
                .foregroundStyle(.white, .black.opacity(0.55))
                .padding(Theme.Spacing.xs)
                #if os(iOS)
                // A full 44-point target, drawn at its own size.
                .padding(Theme.Spacing.s)
                .contentShape(.rect)
                .padding(-Theme.Spacing.s)
                #endif
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(ComposerCopy.remove(item.name)))
        #if os(macOS)
        .help(ComposerCopy.remove)
        #endif
    }

    private var accessibilityLabel: String {
        let kind = switch item.kind {
        case .photo: ComposerCopy.photo
        case .video: ComposerCopy.video
        case .file: ComposerCopy.file
        }
        return [kind, item.name, detail].compactMap(\.self).joined(separator: ", ")
    }

    // The field's corner radius less the row's inset, so the corners nest.
    #if os(macOS)
    private static let height: CGFloat = 64
    private static let radius: CGFloat = 10
    private static let cardWidth: CGFloat = 200
    private static let icon: CGFloat = 32
    private static let removeGlyph: CGFloat = 15
    #else
    private static let height: CGFloat = 84
    private static let radius: CGFloat = 12
    private static let cardWidth: CGFloat = 220
    private static let icon: CGFloat = 40
    private static let removeGlyph: CGFloat = 20
    #endif
}

#if DEBUG
#Preview("Staged", traits: .sizeThatFitsLayout) {
    @Previewable @State var staged = StagedAttachments.preview
    VStack(spacing: 0) {
        ComposerAttachments(staged: staged)
        Text("Message")
            .foregroundStyle(.secondary)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, Theme.Spacing.m)
            .padding(.vertical, 9)
    }
    .glassEffect(.regular, in: .rect(cornerRadius: 20, style: .continuous))
    .padding()
    .frame(width: 400)
}
#endif
