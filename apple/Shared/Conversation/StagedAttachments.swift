import CoreGraphics
import Foundation
import Observation
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers
import XeniaCore
#if os(macOS)
import AppKit
#endif

/// Photos and files waiting in the message field, as Messages keeps them: pasted, dropped or
/// picked, shown above the words, sent with Send and never before. Each shows the moment it
/// arrives; its copy, size and thumbnail fill in as the work behind them (off the main thread)
/// finishes.
@Observable
final class StagedAttachments {
    struct Item: Identifiable, Equatable {
        enum Kind: Equatable { case photo, video, file }

        let id = UUID()
        var kind: Kind
        var name: String
        var size: UInt64?
        var thumbnail: CGImage?
        /// Its copy couldn't be made: it stays to say so until it's removed.
        var failed = false
        var isReady = false
    }

    /// What Send takes: the copy (still being made, maybe) and the work that turns it into an
    /// attachment for the core.
    struct Outgoing: Sendable {
        let name: String
        fileprivate let copy: Task<URL, any Error>

        func attachment() async throws -> Attachment {
            let url = try await copy.value
            defer { StagedFile.remove(url) }
            return try await AttachmentMaker.fromFile(url)
        }
    }

    private(set) var items: [Item] = []
    /// The most the account's server takes, in bytes, once it has said.
    private(set) var limit: UInt64?

    /// Asks the account's server for its limit, the first time something is staged.
    @ObservationIgnored var loadLimit: (() async -> UInt64?)?
    @ObservationIgnored private var askedForLimit = false
    @ObservationIgnored private var copies: [UUID: Task<URL, any Error>] = [:]

    var isEmpty: Bool { items.isEmpty }

    /// Something here can be sent.
    var hasSendable: Bool { items.contains(where: isSendable) }

    func isTooLarge(_ item: Item) -> Bool {
        guard let size = item.size, let limit else { return false }
        return size > limit
    }

    private func isSendable(_ item: Item) -> Bool {
        !item.failed && !isTooLarge(item)
    }

    // MARK: Adding

    /// Files from Finder, Files, the file picker or a drop.
    func stage(files urls: [URL]) {
        for url in urls {
            stage(type: UTType(filenameExtension: url.pathExtension), name: url.lastPathComponent, size: StagedFile.size(of: url)) {
                try await StagedFile.copy(url)
            }
        }
    }

    /// What was pasted or dropped, as item providers (iPhone's pasteboard, Paste in "+").
    /// Text is left to the field.
    func stage(_ providers: [NSItemProvider]) {
        for provider in providers {
            switch PastePlan.take(provider.registeredTypeIdentifiers) {
            case .text:
                continue
            case .fileURL:
                stage(type: nil, name: provider.suggestedName ?? ComposerCopy.pastedFileName(for: nil)) {
                    try await StagedFile.loadFileURL(provider)
                }
            case .file(let type):
                stage(type: type, name: Self.name(provider.suggestedName, type: type)) {
                    try await StagedFile.load(provider, type: type, named: Self.name(provider.suggestedName, type: type))
                }
            case .richText(let type):
                _ = provider.loadDataRepresentation(for: type) { data, _ in
                    guard let data else { return }
                    Task { @MainActor in await self.stagePictures(inRTFD: data) }
                }
            }
        }
    }

    /// Photos and videos chosen in the Photos picker.
    func stage(_ picked: [PhotosPickerItem]) {
        for item in picked {
            let type = item.supportedContentTypes.first
            stage(type: type, name: ComposerCopy.pastedFileName(for: type)) {
                guard let media = try await item.loadTransferable(type: PickedMedia.self) else { throw CocoaError(.fileNoSuchFile) }
                return media.url
            }
        }
    }

    /// A photo or video already copied here (taken with the camera, dropped from Photos).
    func stage(_ media: PickedMedia) {
        stage(type: UTType(filenameExtension: media.url.pathExtension), name: media.url.lastPathComponent, size: StagedFile.size(of: media.url)) {
            media.url
        }
    }

    /// A photo or video whose copy `load` makes.
    func stage(type: UTType?, name: String, load: @escaping () async throws -> URL) {
        stage(type: type, name: name, size: nil, copy: load)
    }

    #if os(macOS)
    /// What was pasted or dropped on the Mac's field, as `plan` read it.
    func stage(from pasteboard: NSPasteboard, plan: PastePlan) {
        let items = pasteboard.pasteboardItems ?? []
        let changeCount = pasteboard.changeCount
        for (index, (item, take)) in zip(items, plan.takes).enumerated() {
            let source = PasteboardSource(pasteboard: pasteboard, item: index, changeCount: changeCount)
            switch take {
            case .text:
                continue
            case .fileURL:
                guard let string = item.string(forType: .fileURL), let url = URL(string: string), url.isFileURL,
                      !AttachmentActions.isOwnDrag(url) else { continue }
                stage(files: [url])
            case .file(let type):
                let name = ComposerCopy.pastedFileName(for: type)
                stage(type: type, name: name, size: nil) {
                    try await StagedFile.write(StagedFile.read(source, type: type), named: name)
                }
            case .richText(let type):
                Task {
                    guard let data = try? await StagedFile.read(source, type: type) else { return }
                    await stagePictures(inRTFD: data)
                }
            }
        }
    }
    #endif

    private func stagePictures(inRTFD data: Data) async {
        for url in await StagedFile.pictures(inRTFD: data) {
            stage(type: UTType(filenameExtension: url.pathExtension), name: url.lastPathComponent, size: StagedFile.size(of: url)) { url }
        }
    }

    private func stage(type: UTType?, name: String, size: UInt64?, copy: @escaping () async throws -> URL) {
        let item = Item(kind: Self.kind(of: type), name: name, size: size)
        items.append(item)
        let task = Task { try await copy() }
        copies[item.id] = task
        loadLimitOnce()
        Task {
            do {
                let url = try await task.value
                let kind = Self.kind(of: UTType(filenameExtension: url.pathExtension) ?? type)
                let size = await StagedFile.measure(url)
                update(item.id) {
                    $0.kind = kind
                    $0.size = size ?? $0.size
                    $0.isReady = true
                }
                let thumbnail = await StagedFile.thumbnail(of: url, side: Self.thumbnailSide, scale: Self.displayScale)
                update(item.id) { $0.thumbnail = thumbnail }
            } catch {
                update(item.id) { $0.failed = true }
            }
        }
    }

    private func update(_ id: UUID, _ change: (inout Item) -> Void) {
        guard let index = items.firstIndex(where: { $0.id == id }) else { return }
        change(&items[index])
    }

    private func loadLimitOnce() {
        guard !askedForLimit, let loadLimit else { return }
        askedForLimit = true
        Task { limit = await loadLimit() }
    }

    // MARK: Removing and sending

    func remove(_ id: UUID) {
        items.removeAll { $0.id == id }
        guard let copy = copies.removeValue(forKey: id) else { return }
        Task {
            if let url = try? await copy.value { StagedFile.remove(url) }
        }
    }

    /// The field went away without sending them: their copies go too.
    func discardAll() {
        for item in items { remove(item.id) }
    }

    /// Everything that can go, in order, taken out of the field. What can't (too large, or
    /// unreadable) stays, saying why.
    func takeSendable() -> [Outgoing] {
        let sending = items.filter(isSendable)
        items.removeAll(where: isSendable)
        return sending.compactMap { item in
            copies.removeValue(forKey: item.id).map { Outgoing(name: item.name, copy: $0) }
        }
    }

    // MARK: Helpers

    static func kind(of type: UTType?) -> Item.Kind {
        guard let type else { return .file }
        if type.conforms(to: .image) { return .photo }
        if type.conforms(to: .movie) || type.conforms(to: .video) { return .video }
        return .file
    }

    private static func name(_ suggested: String?, type: UTType) -> String {
        guard let suggested, !suggested.isEmpty else { return ComposerCopy.pastedFileName(for: type) }
        // A suggested name often comes without its extension ("IMG_0042").
        guard URL(filePath: suggested).pathExtension.isEmpty, let ext = type.preferredFilenameExtension else { return suggested }
        return "\(suggested).\(ext)"
    }

    /// The largest tile the composer draws, in points.
    static let thumbnailSide: CGFloat = 120

    private static var displayScale: CGFloat {
        #if os(macOS)
        NSScreen.main?.backingScaleFactor ?? 2
        #else
        3
        #endif
    }
}

#if DEBUG
extension StagedAttachments {
    /// A photo, a video, a PDF, one still copying and one the server won't take.
    static var preview: StagedAttachments {
        let staged = StagedAttachments()
        staged.limit = 50_000_000
        staged.items = [
            Item(kind: .photo, name: "IMG_0042.heic", size: 2_400_000, thumbnail: swatch(CGColor(red: 1, green: 0.62, blue: 0.04, alpha: 1), width: 160, height: 120), isReady: true),
            Item(kind: .video, name: "Clip.mov", size: 18_000_000, thumbnail: swatch(CGColor(red: 0.19, green: 0.69, blue: 0.78, alpha: 1), width: 90, height: 160), isReady: true),
            Item(kind: .file, name: "Quarterly Report.pdf", size: 1_200_000, isReady: true),
            Item(kind: .photo, name: "Pasted Image.png"),
            Item(kind: .video, name: "Holiday.mov", size: 320_000_000, isReady: true),
        ]
        return staged
    }

    private static func swatch(_ color: CGColor, width: Int, height: Int) -> CGImage? {
        let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        context?.setFillColor(color)
        context?.fill(CGRect(x: 0, y: 0, width: width, height: height))
        return context?.makeImage()
    }
}
#endif
