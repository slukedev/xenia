import Intents
import SwiftUI
import XeniaCore

#if os(macOS)
import AppKit

/// Xenia in the Mac's Share menu: what's shared goes to a conversation chosen from the list, with
/// an optional message. The extension opens the app's session from the shared stores; it never
/// syncs.
final class ShareViewController: NSViewController {
    private let model = ShareModel()

    override func loadView() {
        view = NSHostingView(rootView: ShareView(model: model))
        preferredContentSize = NSSize(width: 420, height: 520)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        setLogSink(sink: CoreLog())
        model.onFinish = { [weak self] sent in
            guard let context = self?.extensionContext else { return }
            if sent {
                context.completeRequest(returningItems: nil)
            } else {
                context.cancelRequest(withError: CocoaError(.userCancelled))
            }
        }
        let items = extensionContext?.inputItems.compactMap { $0 as? NSExtensionItem } ?? []
        // The Mac's share menu doesn't say which suggested conversation was picked.
        model.start(items: items, intent: nil)
    }
}
#else
import UIKit

/// Xenia in the share sheet: what's shared goes to a conversation chosen from the list, with an
/// optional message, as in Messages. The extension opens the app's session from the shared
/// stores; it never syncs.
final class ShareViewController: UIViewController {
    private let model = ShareModel()

    override func viewDidLoad() {
        super.viewDidLoad()
        setLogSink(sink: CoreLog())
        let host = UIHostingController(rootView: ShareView(model: model))
        addChild(host)
        host.view.frame = view.bounds
        host.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(host.view)
        host.didMove(toParent: self)

        model.onFinish = { [weak self] sent in
            guard let context = self?.extensionContext else { return }
            if sent {
                context.completeRequest(returningItems: nil)
            } else {
                context.cancelRequest(withError: CocoaError(.userCancelled))
            }
        }
        let items = extensionContext?.inputItems.compactMap { $0 as? NSExtensionItem } ?? []
        model.start(items: items, intent: extensionContext?.intent)
    }
}
#endif
