import Foundation

/// The Darwin notification an extension posts after leaving messages for the app to send (a
/// share handed off, a reply from a notification), so a running app sends them now rather than
/// at its next launch.
enum OutboxSignal {
    nonisolated static let name = "dev.xenia.outbox"

    nonisolated static func post() {
        CFNotificationCenterPostNotification(
            CFNotificationCenterGetDarwinNotifyCenter(),
            CFNotificationName(name as CFString),
            nil,
            nil,
            true
        )
    }
}

/// Calls `handler` whenever an extension posts `OutboxSignal`, until it's released.
nonisolated final class OutboxObserver: Sendable {
    private let handler: @Sendable () -> Void

    init(handler: @escaping @Sendable () -> Void) {
        self.handler = handler
        CFNotificationCenterAddObserver(
            CFNotificationCenterGetDarwinNotifyCenter(),
            Unmanaged.passUnretained(self).toOpaque(),
            { _, observer, _, _, _ in
                guard let observer else { return }
                Unmanaged<OutboxObserver>.fromOpaque(observer).takeUnretainedValue().handler()
            },
            OutboxSignal.name as CFString,
            nil,
            .deliverImmediately
        )
    }

    deinit {
        CFNotificationCenterRemoveObserver(
            CFNotificationCenterGetDarwinNotifyCenter(),
            Unmanaged.passUnretained(self).toOpaque(),
            CFNotificationName(OutboxSignal.name as CFString),
            nil
        )
    }
}
