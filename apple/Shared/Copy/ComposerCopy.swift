import Foundation
import UniformTypeIdentifiers

/// What the message field says about the photos and files waiting in it.
nonisolated enum ComposerCopy {
    static let photo = String(localized: "Photo")
    static let video = String(localized: "Video")
    static let file = String(localized: "File")
    static let remove = String(localized: "Remove")
    static let unreadable = String(localized: "Xenia couldn’t read this file.")

    static func remove(_ name: String) -> String {
        String(localized: "Remove \(name)")
    }

    /// One sentence on a file the account's server won't take.
    static func overLimit(_ bytes: UInt64) -> String {
        let limit = Int64(clamping: bytes).formatted(.byteCount(style: .file))
        return String(localized: "Over the server’s \(limit) limit.")
    }

    static func size(_ bytes: UInt64) -> String {
        Int64(clamping: bytes).formatted(.byteCount(style: .file))
    }

    /// A name for something pasted without one, with its type's extension.
    static func pastedFileName(for type: UTType?) -> String {
        let name = if type?.conforms(to: .image) == true {
            String(localized: "Pasted Image")
        } else if type?.conforms(to: .audiovisualContent) == true {
            String(localized: "Pasted Video")
        } else {
            String(localized: "Pasted File")
        }
        return type?.preferredFilenameExtension.map { "\(name).\($0)" } ?? name
    }
}
