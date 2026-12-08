import Foundation
import Testing
import UniformTypeIdentifiers
@testable import Xenia
#if os(macOS)
import AppKit
#endif

@Suite("Pasting into the message field")
struct PasteTests {
    @Test("Each item is attached or typed by what it is", arguments: [
        // A screenshot, a photo, a GIF.
        (["public.png"], PastePlan.Take.file(.png)),
        (["public.heic", "public.jpeg"], .file(.heic)),
        (["com.compuserve.gif", "public.tiff"], .file(.gif)),
        // The Mac's TIFF gives way to the picture's own format, wherever it's listed.
        (["public.tiff", "NeXT TIFF v4.0 pasteboard type", "public.png"], .file(.png)),
        (["public.tiff"], .file(.tiff)),
        // An image copied in Safari, with its link and web archive.
        (["public.tiff", "com.apple.webarchive", "public.url", "public.utf8-plain-text"], .file(.tiff)),
        (["com.apple.quicktime-movie"], .file(.quickTimeMovie)),
        (["com.adobe.pdf"], .file(.pdf)),
        (["public.zip-archive"], .file(.zip)),
        // Finder: the file, not its name or icon.
        (["public.file-url", "com.apple.icns", "public.utf8-plain-text"], .fileURL),
        // Notes and TextEdit: words and the pictures among them.
        (["com.apple.flat-rtfd", "public.rtf", "public.utf8-plain-text"], .richText(.flatRTFD)),
        // A link stays a link.
        (["public.url", "public.utf8-plain-text"], .text),
        (["public.utf8-plain-text"], .text),
        // A document's text with a picture of itself is the text.
        (["public.rtf", "com.adobe.pdf", "public.tiff", "public.utf8-plain-text"], .text),
        (["public.html", "public.png", "public.utf8-plain-text"], .text),
        // Nothing it can tell: left to the field.
        (["dyn.ah62d4rv4gu8y", "Apple Web Archive pasteboard type"], .text),
        ([], .text),
    ] as [([String], PastePlan.Take)])
    func take(types: [String], expected: PastePlan.Take) {
        #expect(PastePlan.take(types) == expected)
    }

    @Test("Rich text pastes its words as well as staging its pictures")
    func mixed() {
        let plan = PastePlan([["public.png"], ["com.apple.flat-rtfd", "public.utf8-plain-text"]])
        #expect(plan.attaches)
        #expect(plan.hasText)

        let photos = PastePlan([["public.jpeg"], ["public.png"]])
        #expect(photos.attaches)
        #expect(!photos.hasText)

        #expect(!PastePlan([["public.url", "public.utf8-plain-text"]]).attaches)
    }

    @Test("Send takes what the server takes and leaves the rest, saying why")
    func overLimit() async throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: "PasteTests-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let small = folder.appending(path: "notes.txt")
        let large = folder.appending(path: "archive.zip")
        try Data(repeating: 1, count: 10).write(to: small)
        try Data(repeating: 2, count: 500).write(to: large)

        let staged = StagedAttachments()
        staged.loadLimit = { 100 }
        staged.stage(files: [small, large])
        try await until { staged.limit != nil && staged.items.allSatisfy(\.isReady) }

        #expect(staged.items.map(\.kind) == [.file, .file])
        #expect(staged.items.map { staged.isTooLarge($0) } == [false, true])
        let sending = staged.takeSendable()
        #expect(sending.map(\.name) == ["notes.txt"])
        #expect(staged.items.map(\.name) == ["archive.zip"])
        #expect(!staged.hasSendable)

        let first = try #require(sending.first)
        let attachment = try await first.attachment()
        #expect(attachment.filename == "notes.txt")
        #expect(attachment.size == 10)
        AttachmentMaker.remove(attachment)
    }

    @Test("A staged file goes when it's removed")
    func remove() async throws {
        let source = FileManager.default.temporaryDirectory.appending(path: "PasteTests-\(UUID().uuidString).txt")
        try Data("hello".utf8).write(to: source)
        defer { try? FileManager.default.removeItem(at: source) }

        let staged = StagedAttachments()
        staged.stage(files: [source])
        try await until { staged.items.first?.isReady == true }
        let id = try #require(staged.items.first?.id)
        staged.remove(id)
        #expect(staged.isEmpty)
        #expect(staged.takeSendable().isEmpty)
        // The original is never touched.
        #expect(FileManager.default.fileExists(atPath: source.path(percentEncoded: false)))
    }

    @Test("Pasted photos and files are staged from their own representation; text is left to the field")
    func providers() async throws {
        let png = NSItemProvider(item: Self.png as NSData, typeIdentifier: UTType.png.identifier)
        png.suggestedName = "Screenshot"
        let pdf = NSItemProvider(item: Data("%PDF-1.4".utf8) as NSData, typeIdentifier: UTType.pdf.identifier)
        let link = NSItemProvider(object: "https://example.org" as NSString)

        let staged = StagedAttachments()
        staged.stage([png, link, pdf])
        #expect(staged.items.map(\.kind) == [.photo, .file])
        #expect(staged.items.map(\.name) == ["Screenshot.png", "Pasted File.pdf"])
        try await until { staged.items.allSatisfy(\.isReady) }
        #expect(staged.items.allSatisfy { !$0.failed })
        #expect(staged.items.first?.size == UInt64(Self.png.count))
        for item in staged.items { staged.remove(item.id) }
    }

    /// A one-pixel PNG.
    private static let png = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")!

    @Test("Pasted things without a name are named for what they are", arguments: [
        (UTType.png, "Pasted Image.png"),
        (.quickTimeMovie, "Pasted Video.mov"),
        (.pdf, "Pasted File.pdf"),
    ])
    func names(type: UTType, expected: String) {
        #expect(ComposerCopy.pastedFileName(for: type) == expected)
    }

    #if os(macOS)
    @Test("Files copied in Finder are attached, every one")
    func finderFiles() {
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        let files = [URL(filePath: "/tmp/a.pdf"), URL(filePath: "/tmp/b.zip")]
        pasteboard.writeObjects(files as [NSURL])
        #expect(PastePlan(pasteboard).takes == [.fileURL, .fileURL])
    }

    @Test("A picture copied in Preview is staged as a photo")
    func previewImage() async throws {
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        let image = NSImage(size: NSSize(width: 8, height: 8), flipped: false) { rect in
            NSColor.systemOrange.setFill()
            rect.fill()
            return true
        }
        pasteboard.writeObjects([image])
        let plan = PastePlan(pasteboard)
        #expect(plan.takes == [.file(.tiff)])

        let staged = StagedAttachments()
        staged.stage(from: pasteboard, plan: plan)
        #expect(staged.items.map(\.kind) == [.photo])
        #expect(staged.items.first?.name == "Pasted Image.tiff")
        try await until { staged.items.first?.isReady == true }
        #expect(staged.items.first?.failed == false)
        staged.remove(try #require(staged.items.first?.id))
    }

    @Test("Text pastes as text")
    func text() {
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        pasteboard.setString("https://example.org", forType: .string)
        #expect(!PastePlan(pasteboard).attaches)
    }
    #endif

    /// Waits for the work behind the staged items, up to a few seconds.
    private func until(_ done: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !done(), ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        try #require(done())
    }
}
