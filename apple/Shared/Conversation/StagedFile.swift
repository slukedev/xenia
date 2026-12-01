import Foundation
import QuickLookThumbnailing
import UniformTypeIdentifiers
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The composer's own copies of what's waiting to be sent, each in a folder of its own under
/// `PickedMedia.folder` (cleared at launch). Copies stream from file to file, so a long video
/// never sits in memory, and every bit of the work runs off the main thread.
nonisolated enum StagedFile {
    /// A file from Finder, Files or a drop, copied while its access lasts.
    @concurrent
    static func copy(_ source: URL) async throws -> URL {
        let accessing = source.startAccessingSecurityScopedResource()
        defer { if accessing { source.stopAccessingSecurityScopedResource() } }
        let destination = try newFile(named: source.lastPathComponent)
        try FileManager.default.copyItem(at: source, to: destination)
        return destination
    }

    /// Bytes read from the pasteboard (a picture copied on the Mac), written to a file.
    @concurrent
    static func write(_ data: Data, named name: String) async throws -> URL {
        let destination = try newFile(named: name)
        try data.write(to: destination)
        return destination
    }

    #if os(macOS)
    /// One representation of a pasteboard item, read off the main thread: a big picture takes a
    /// while to come over from the app that copied it. Nothing if the pasteboard changed since.
    @concurrent
    static func read(_ source: PasteboardSource, type: UTType) async throws -> Data {
        let board = source.pasteboard
        guard board.changeCount == source.changeCount, let items = board.pasteboardItems, source.item < items.count,
              let data = items[source.item].data(forType: NSPasteboard.PasteboardType(type.identifier)),
              board.changeCount == source.changeCount else { throw CocoaError(.fileReadUnknown) }
        return data
    }
    #endif

    /// One representation of a pasted or dropped item, as the file the system hands over. That
    /// file only lasts for the callback, so it's copied there.
    static func load(_ provider: NSItemProvider, type: UTType, named name: String) async throws -> URL {
        let destination = try newFile(named: name)
        return try await withCheckedThrowingContinuation { continuation in
            _ = provider.loadFileRepresentation(for: type, openInPlace: false) { url, _, error in
                guard let url else {
                    continuation.resume(throwing: error ?? CocoaError(.fileReadUnknown))
                    return
                }
                continuation.resume(with: Result { try FileManager.default.copyItem(at: url, to: destination); return destination })
            }
        }
    }

    /// A file's own URL from a pasted or dropped item that carries one.
    static func loadFileURL(_ provider: NSItemProvider) async throws -> URL {
        let url: URL = try await withCheckedThrowingContinuation { continuation in
            _ = provider.loadObject(ofClass: URL.self) { url, error in
                continuation.resume(with: url.map(Result.success) ?? .failure(error ?? CocoaError(.fileReadUnknown)))
            }
        }
        return try await copy(url)
    }

    /// The pictures inside rich text, each written to a file under the name it had.
    @concurrent
    static func pictures(inRTFD data: Data) async -> [URL] {
        guard let text = try? NSAttributedString(data: data, options: [.documentType: NSAttributedString.DocumentType.rtfd], documentAttributes: nil) else {
            return []
        }
        var wrappers: [FileWrapper] = []
        text.enumerateAttribute(.attachment, in: NSRange(location: 0, length: text.length)) { value, _, _ in
            if let wrapper = (value as? NSTextAttachment)?.fileWrapper, wrapper.isRegularFile { wrappers.append(wrapper) }
        }
        return wrappers.compactMap { wrapper in
            guard let contents = wrapper.regularFileContents else { return nil }
            let name = wrapper.preferredFilename ?? wrapper.filename ?? ComposerCopy.pastedFileName(for: nil)
            return try? newFile(named: name).writing(contents)
        }
    }

    /// The file's size on disk, in bytes.
    static func size(of url: URL) -> UInt64? {
        (try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize).map(UInt64.init)
    }

    @concurrent
    static func measure(_ url: URL) async -> UInt64? {
        size(of: url)
    }

    /// A picture of the file for the composer: the photo or a video frame, a PDF's first page,
    /// or the file type's icon. `side` is in points.
    @concurrent
    static func thumbnail(of url: URL, side: CGFloat, scale: CGFloat) async -> CGImage? {
        let request = QLThumbnailGenerator.Request(fileAt: url, size: CGSize(width: side, height: side), scale: scale, representationTypes: .all)
        return try? await QLThumbnailGenerator.shared.generateBestRepresentation(for: request).cgImage
    }

    /// Done with it: sent (the core has its own copy) or removed from the composer.
    static func remove(_ url: URL) {
        let folder = url.deletingLastPathComponent()
        // Only folders this made, never a file someone picked from their own disk.
        guard folder.deletingLastPathComponent().standardizedFileURL == PickedMedia.folder.standardizedFileURL else { return }
        try? FileManager.default.removeItem(at: folder)
    }

    private static func newFile(named name: String) throws -> URL {
        let folder = PickedMedia.folder.appending(path: UUID().uuidString, directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        // A name from the pasteboard is someone else's: never let it reach outside the folder.
        let safe = name.replacing("/", with: "-").replacing(":", with: "-")
        return folder.appending(path: safe.isEmpty || safe.hasPrefix(".") ? ComposerCopy.pastedFileName(for: nil) : safe)
    }
}

private extension URL {
    nonisolated func writing(_ data: Data) throws -> URL {
        try data.write(to: self)
        return self
    }
}

#if os(macOS)
/// One item on a pasteboard as it was when pasted. Reading a pasteboard is safe from any thread;
/// the change count catches it changing in between.
nonisolated struct PasteboardSource: @unchecked Sendable {
    let pasteboard: NSPasteboard
    let item: Int
    let changeCount: Int
}
#endif
