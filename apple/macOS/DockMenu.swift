import AppKit
import XeniaCore

extension XeniaAppDelegate {
    /// Control-clicking the Dock icon: New Message, then the pinned conversations, as Messages
    /// offers its people there.
    func applicationDockMenu(_ sender: NSApplication) -> NSMenu? {
        guard let model = Self.model, model.phase == .ready else { return nil }
        let menu = NSMenu()
        if !model.accounts(where: \.directChats).isEmpty {
            menu.addItem(DockMenuItem(title: ComposeCopy.newMessage) {
                model.showMainWindow()
                model.navigation.sheet = .newMessage(model.navigation.sidebar.accountID)
            })
        }
        let pins = model.together.list.pins.filter { !$0.isInvite }.prefix(Self.dockPins)
        if !pins.isEmpty, !menu.items.isEmpty { menu.addItem(.separator()) }
        for room in pins {
            let ref = room.ref
            menu.addItem(DockMenuItem(title: room.name) {
                model.showMainWindow()
                model.navigation.open(ref)
            })
        }
        return menu.items.isEmpty ? nil : menu
    }

    private static let dockPins = 8
}

/// A Dock menu item that runs a closure. The item holds its handler, since targets aren't
/// retained.
private func DockMenuItem(title: String, action: @escaping () -> Void) -> NSMenuItem {
    let handler = DockMenuHandler(action)
    let item = NSMenuItem(title: title, action: #selector(DockMenuHandler.run), keyEquivalent: "")
    item.target = handler
    item.representedObject = handler
    return item
}

private final class DockMenuHandler: NSObject {
    private let action: () -> Void

    init(_ action: @escaping () -> Void) {
        self.action = action
    }

    @objc func run() { action() }
}
