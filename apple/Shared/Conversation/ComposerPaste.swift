import ObjectiveC
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// Pasting photos and files into the message field stages them there, as in Messages: by ⌘V,
/// Edit > Paste, the field's own menu or a drop on the Mac, and the field's Paste on iPhone.
/// Text still pastes as text, and rich text pastes its words while its pictures are staged.
///
/// The field is SwiftUI's own text view, which reads only text. That text view is given a
/// subclass that also takes what `PastePlan` says to attach, while it's editing a message field;
/// any other field it edits reads as before.
///
/// Why a runtime subclass: every way in reaches the text view's paste (`readSelection(from:type:)`
/// on the Mac, `paste(_:)` on iPhone) and nothing public sits in front of it. `onPasteCommand`
/// and `pasteDestination` only hear Paste when no text view takes it first, and miss the field's
/// own menu and drops. The subclass overrides only public text view methods and falls back to
/// the original's, so if SwiftUI's view ever changes shape, pasting is text-only again rather
/// than broken.
enum ComposerPaste {
    #if os(macOS)
    typealias TextView = NSTextView
    /// Stages what `plan` says to attach from the pasteboard.
    typealias Handler = (NSPasteboard, PastePlan) -> Void
    #else
    typealias TextView = UITextView
    /// Stages what's attachable among the pasteboard's items.
    typealias Handler = ([NSItemProvider]) -> Void
    #endif

    private static let prefix = "XeniaComposerPaste_"
    private static let handlers = NSMapTable<TextView, HandlerBox>.weakToStrongObjects()

    private final class HandlerBox {
        let handler: Handler
        /// The field being edited when this was installed. On the Mac the text view is SwiftUI's
        /// field editor, which can go on to edit another field in the window: that one only takes text.
        weak var field: AnyObject?

        init(_ handler: @escaping Handler, field: AnyObject?) {
            self.handler = handler
            self.field = field
        }
    }

    /// Lets this text view take attachments, handing them to `handler`. Safe to call again.
    static func install(on textView: TextView, handler: @escaping Handler) {
        handlers.setObject(HandlerBox(handler, field: textView.delegate), forKey: textView)
        guard let current = object_getClass(textView) else { return }
        let name = NSStringFromClass(current)
        // Already done, or the class belongs to key-value observing, which mustn't be subclassed.
        guard !name.hasPrefix(prefix), !name.hasPrefix("NSKVONotifying_"),
              let subclass = subclass(of: current) else { return }
        object_setClass(textView, subclass)
    }

    /// The handler for what this text view is editing now, if it's a message field.
    fileprivate static func handler(for textView: TextView) -> Handler? {
        guard let box = handlers.object(forKey: textView), let field = box.field, field === textView.delegate else { return nil }
        return box.handler
    }

    #if os(macOS)
    /// Types the field reads beyond text, so Paste is offered and drops are taken.
    private static let attachableTypes: [NSPasteboard.PasteboardType] = [
        .fileURL, .png, .tiff, .pdf, .rtfd,
        NSPasteboard.PasteboardType("public.jpeg"), NSPasteboard.PasteboardType("public.heic"),
        NSPasteboard.PasteboardType("com.compuserve.gif"), NSPasteboard.PasteboardType("public.movie"),
    ]

    private static func subclass(of base: AnyClass) -> AnyClass? {
        let name = prefix + NSStringFromClass(base)
        if let existing = NSClassFromString(name) { return existing }
        let readable = #selector(getter: NSTextView.readablePasteboardTypes)
        let read = #selector(NSTextView.readSelection(from:type:))
        guard let readableMethod = class_getInstanceMethod(base, readable),
              let readMethod = class_getInstanceMethod(base, read),
              let subclass = objc_allocateClassPair(base, name, 0)
        else { return nil }

        typealias ReadableIMP = @convention(c) (AnyObject, Selector) -> NSArray
        typealias ReadIMP = @convention(c) (AnyObject, Selector, NSPasteboard, NSString) -> Bool
        let baseReadable = unsafeBitCast(method_getImplementation(readableMethod), to: ReadableIMP.self)
        let baseRead = unsafeBitCast(method_getImplementation(readMethod), to: ReadIMP.self)

        let readableTypes: @convention(block) (NSTextView) -> NSArray = { view in
            let base = baseReadable(view, readable)
            guard MainActor.assumeIsolated({ handler(for: view) != nil }) else { return base }
            let text = (base as? [String] ?? []).filter { $0 != NSPasteboard.PasteboardType.fileURL.rawValue }
            return ([NSPasteboard.PasteboardType.fileURL.rawValue] + text + attachableTypes.dropFirst().map(\.rawValue)) as NSArray
        }
        let readSelection: @convention(block) (NSTextView, NSPasteboard, NSString) -> Bool = { view, pasteboard, type in
            let plan = MainActor.assumeIsolated { () -> PastePlan? in
                guard let handler = handler(for: view) else { return nil }
                let plan = PastePlan(pasteboard)
                guard plan.attaches else { return nil }
                handler(pasteboard, plan)
                return plan
            }
            guard let plan else { return baseRead(view, read, pasteboard, type) }
            // Rich text's words, or text copied alongside the files.
            if plan.hasText, pasteboard.availableType(from: [.string]) != nil {
                _ = baseRead(view, read, pasteboard, NSPasteboard.PasteboardType.string.rawValue as NSString)
            }
            return true
        }
        class_addMethod(subclass, readable, imp_implementationWithBlock(readableTypes), method_getTypeEncoding(readableMethod))
        class_addMethod(subclass, read, imp_implementationWithBlock(readSelection), method_getTypeEncoding(readMethod))
        objc_registerClassPair(subclass)
        return subclass
    }
    #else
    /// The pasteboard's items, by the types each offers. Asking reads nothing, so iOS shows no
    /// paste banner.
    private static var plan: PastePlan {
        PastePlan(UIPasteboard.general.types(forItemSet: nil) ?? [])
    }

    private static func subclass(of base: AnyClass) -> AnyClass? {
        let name = prefix + NSStringFromClass(base)
        if let existing = NSClassFromString(name) { return existing }
        let canPerform = #selector(UIResponder.canPerformAction(_:withSender:))
        let paste = #selector(UIResponderStandardEditActions.paste(_:))
        guard let canPerformMethod = class_getInstanceMethod(base, canPerform),
              let pasteMethod = class_getInstanceMethod(base, paste),
              let subclass = objc_allocateClassPair(base, name, 0)
        else { return nil }

        typealias CanPerformIMP = @convention(c) (AnyObject, Selector, Selector, AnyObject?) -> Bool
        typealias PasteIMP = @convention(c) (AnyObject, Selector, AnyObject?) -> Void
        let baseCanPerform = unsafeBitCast(method_getImplementation(canPerformMethod), to: CanPerformIMP.self)
        let basePaste = unsafeBitCast(method_getImplementation(pasteMethod), to: PasteIMP.self)

        let canPerformAction: @convention(block) (UITextView, Selector, AnyObject?) -> Bool = { view, action, sender in
            if action == paste, MainActor.assumeIsolated({ handler(for: view) != nil && plan.attaches }) { return true }
            return baseCanPerform(view, canPerform, action, sender)
        }
        let pasteAction: @convention(block) (UITextView, AnyObject?) -> Void = { view, sender in
            let pastesText = MainActor.assumeIsolated { () -> Bool in
                let plan = plan
                guard plan.attaches, let handler = handler(for: view) else { return true }
                handler(UIPasteboard.general.itemProviders)
                return plan.hasText
            }
            if pastesText { basePaste(view, paste, sender) }
        }
        class_addMethod(subclass, canPerform, imp_implementationWithBlock(canPerformAction), method_getTypeEncoding(canPerformMethod))
        class_addMethod(subclass, paste, imp_implementationWithBlock(pasteAction), method_getTypeEncoding(pasteMethod))
        objc_registerClassPair(subclass)
        return subclass
    }

    /// The text view taking the keys, once focus has landed on the field.
    static var focusedTextView: UITextView? {
        found = nil
        UIApplication.shared.sendAction(#selector(UIResponder.xeniaReportPasteResponder), to: nil, from: nil, for: nil)
        return found as? UITextView
    }

    fileprivate static weak var found: UIResponder?
    #endif
}

#if os(iOS)
private extension UIResponder {
    @objc func xeniaReportPasteResponder() {
        ComposerPaste.found = self
    }
}
#endif
