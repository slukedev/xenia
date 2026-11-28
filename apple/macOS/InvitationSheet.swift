import AppKit
import CoreTransferable
import SwiftUI
import UniformTypeIdentifiers

/// Use Invitation on the Mac, which rarely has a camera pointed at a code: paste or type the
/// link, or drop, paste or choose a picture of the code. Calls `found` with the first link
/// Xenia understands; the caller decides what it leads to and asks before anything happens.
struct CodeSheet: View {
    let found: (String) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var isTargeted = false
    @State private var isChoosing = false
    @State private var isReading = false
    @State private var problem: String?

    var body: some View {
        VStack(spacing: 0) {
            VStack(spacing: Theme.Spacing.l) {
                dropWell
                HStack(spacing: Theme.Spacing.s) {
                    TextField(OnboardingCopy.linkPrompt, text: $text)
                        .textFieldStyle(.roundedBorder)
                        .autocorrectionDisabled()
                        .onSubmit(openText)
                    Button(OnboardingCopy.open, action: openText)
                        .disabled(OnboardingRoute.parse(text) == nil)
                }
                if let problem {
                    Text(problem)
                        .font(.callout)
                        .foregroundStyle(.red)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .fixedSize(horizontal: false, vertical: true)
                        .transition(.opacity)
                }
            }
            .padding(Theme.Spacing.xl)
            .animation(Theme.Motion.contentFade, value: problem)
            Divider()
            HStack {
                Button(OnboardingCopy.chooseImage) { isChoosing = true }
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(OnboardingCopy.open, action: openText)
                    .keyboardShortcut(.defaultAction)
                    .disabled(OnboardingRoute.parse(text) == nil)
            }
            .padding(Theme.Spacing.l)
        }
        .frame(width: 420)
        .onChange(of: text) { problem = nil }
        // ⌘V with nothing else taking it: a copied link or a copied picture of a code.
        .onPasteCommand(of: [.plainText, .url, .png, .tiff, .image]) { _ in pasteFromPasteboard() }
        .fileImporter(isPresented: $isChoosing, allowedContentTypes: [.image]) { result in
            guard case .success(let url) = result else { return }
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            guard let data = try? Data(contentsOf: url) else {
                problem = OnboardingCopy.nothingFound
                return
            }
            read(.image(data))
        }
    }

    private var dropWell: some View {
        VStack(spacing: Theme.Spacing.s) {
            ZStack {
                Image(systemName: "qrcode")
                    .font(.system(size: 40, weight: .regular))
                    .foregroundStyle(isTargeted ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
                    .opacity(isReading ? 0 : 1)
                if isReading {
                    ProgressView()
                }
            }
            .frame(height: 48)
            Text(OnboardingCopy.dropPrompt)
                .font(.callout)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
        .frame(height: 150)
        .background(isTargeted ? AnyShapeStyle(.tint.opacity(0.08)) : AnyShapeStyle(.fill.quaternary), in: .rect(cornerRadius: 12, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(isTargeted ? AnyShapeStyle(.tint) : AnyShapeStyle(.separator), style: StrokeStyle(lineWidth: isTargeted ? 2 : 1, dash: [6, 4]))
        }
        .animation(Theme.Motion.hover, value: isTargeted)
        .dropDestination(for: DroppedCode.self) { items, _ in
            guard let item = items.first else { return false }
            read(item)
            return true
        } isTargeted: { isTargeted = $0 }
        .accessibilityElement(children: .combine)
    }

    private func openText() {
        read(.text(text))
    }

    private func pasteFromPasteboard() {
        let pasteboard = NSPasteboard.general
        if let string = pasteboard.string(forType: .string) {
            // A link Xenia understands opens; anything else lands in the field to fix.
            if let parsed = OnboardingRoute.parse(string) {
                found(parsed.raw)
            } else {
                text = string
            }
        } else if let data = pasteboard.data(forType: .png) ?? pasteboard.data(forType: .tiff) {
            read(.image(data))
        }
    }

    private func read(_ item: DroppedCode) {
        problem = nil
        switch item {
        case .text(let string):
            guard let parsed = OnboardingRoute.parse(string) else {
                problem = OnboardingCopy.nothingFound
                return
            }
            found(parsed.raw)
        case .image(let data):
            isReading = true
            Task {
                let link = await QRCode.onboardingLink(inImageData: data)
                isReading = false
                if let link {
                    found(link)
                } else {
                    problem = OnboardingCopy.nothingFound
                }
            }
        }
    }
}

/// What can be dropped on the well: a picture of a code (a file or the image itself), a link or
/// some text.
nonisolated private enum DroppedCode: Transferable, Sendable {
    case text(String)
    case image(Data)

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .image) { received in
            DroppedCode.image(try Data(contentsOf: received.file))
        }
        DataRepresentation(importedContentType: .image) { data in
            DroppedCode.image(data)
        }
        ProxyRepresentation(importing: { (url: URL) in DroppedCode.text(url.absoluteString) })
        ProxyRepresentation(importing: { (string: String) in DroppedCode.text(string) })
    }
}
