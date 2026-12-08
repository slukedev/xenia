import UniformTypeIdentifiers
#if os(macOS)
import AppKit
#endif

/// What a paste or a drop brings to the message field, item by item, from the types each item
/// offers (in the order its source prefers them). Nothing is read to decide, so asking shows no
/// paste banner on iPhone.
nonisolated struct PastePlan: Equatable, Sendable {
    enum Take: Equatable, Sendable {
        /// Words, a link, or a document's text: the field takes it as text.
        case text
        /// A file copied in Finder: attached from where it is.
        case fileURL
        /// A photo, a video or a file, attached from this representation.
        case file(UTType)
        /// Rich text that can hold pictures (copied from Notes or TextEdit): the field takes its
        /// words, and the pictures in it are attached.
        case richText(UTType)
    }

    let takes: [Take]

    init(_ items: [[String]]) {
        takes = items.map(Self.take)
    }

    /// Something in it is attached rather than typed.
    var attaches: Bool {
        takes.contains { $0 != .text }
    }

    /// Something in it is words for the field.
    var hasText: Bool {
        takes.contains { $0 == .text || $0.isRichText }
    }

    static func take(_ identifiers: [String]) -> Take {
        // Legacy pasteboard names ("NeXT TIFF v4.0 pasteboard type") and types made up on the
        // spot ("dyn.") say nothing about what the item is.
        let types = identifiers.compactMap { id in id.hasPrefix("dyn.") ? nil : UTType(id) }
        if types.contains(.fileURL) { return .fileURL }
        if let rtfd = types.first(where: { $0.conforms(to: .rtfd) || $0.conforms(to: .flatRTFD) }) {
            return .richText(rtfd)
        }
        // A document's text often carries a picture of itself as well: that's text. (A picture
        // copied in Safari comes as a web archive too, but never as rich text.)
        let rich = types.contains { $0.conforms(to: .rtf) || $0.conforms(to: .html) }
        let images = types.filter { $0.conforms(to: .image) }
        // TIFF is what the Mac copies alongside the picture's own format: the original is better.
        let picture = images.first { !$0.conforms(to: .tiff) } ?? images.first
        if !rich {
            // A picture copied with its link or a caption is the picture.
            if let picture { return .file(picture) }
            if let movie = types.first(where: { $0.conforms(to: .audiovisualContent) }) { return .file(movie) }
        }
        let textual = types.contains { $0.conforms(to: .text) || $0.conforms(to: .url) }
        if rich || textual { return .text }
        // Anything else that's content: a PDF, an archive, a document from Files.
        if let file = types.first(where: { $0.conforms(to: .data) || $0.conforms(to: .package) }) {
            return .file(file)
        }
        return .text
    }
}

nonisolated private extension PastePlan.Take {
    var isRichText: Bool {
        if case .richText = self { true } else { false }
    }
}

#if os(macOS)
extension PastePlan {
    init(_ pasteboard: NSPasteboard) {
        self.init((pasteboard.pasteboardItems ?? []).map { $0.types.map(\.rawValue) })
    }
}
#endif
