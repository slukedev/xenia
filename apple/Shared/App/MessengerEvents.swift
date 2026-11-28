import Foundation
import Synchronization
import XeniaCore

/// The lists as one state arrived, with what changed since the last: worked out where the core
/// calls (off the main thread), so the main thread only assigns.
nonisolated struct ListUpdate: Sendable {
    var state: ListState
    var directory: ConversationDirectory
    var changes: ConversationDirectory.Changes
}

/// Receives the core's reports on its threads and hands them to the model on the main thread, in
/// the order they were sent. Lists that arrive faster than the main thread takes them are merged
/// into one hop: only the newest is drawn, and no read conversation's notifications are missed.
final class MessengerEvents: MessengerListener, @unchecked Sendable {
    // Set once, right after init, on the main thread; read only from main-thread blocks.
    nonisolated(unsafe) weak var model: AppModel?

    private nonisolated let lists = Mutex(Lists())

    private nonisolated struct Lists: Sendable {
        var directory = ConversationDirectory()
        var revision: UInt64 = 0
        /// Waiting for the main thread to take it.
        var pending: ListUpdate?
    }

    nonisolated init() {}

    private nonisolated func deliver(_ work: @escaping @MainActor (AppModel) -> Void) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                if let model = self.model { work(model) }
            }
        }
    }

    nonisolated func onAccountsChanged(accounts: [AccountInfo]) {
        deliver { $0.apply(accounts: accounts) }
    }

    nonisolated func onListChanged(state: ListState) {
        let schedules: Bool = lists.withLock { lists in
            // A state older than one already taken has nothing new.
            guard state.revision > lists.revision else { return false }
            lists.revision = state.revision
            let (directory, changes) = lists.directory.updated(with: state)
            lists.directory = directory
            if var pending = lists.pending {
                pending.state = state
                pending.directory = directory
                pending.changes.changed.formUnion(changes.changed)
                pending.changes.nowRead.formUnion(changes.nowRead)
                pending.changes.removed.formUnion(changes.removed)
                pending.changes.removed.subtract(directory.refs)
                lists.pending = pending
                return false
            }
            lists.pending = ListUpdate(state: state, directory: directory, changes: changes)
            return true
        }
        guard schedules else { return }
        deliver { model in
            guard let update = self.lists.withLock({ lists in
                defer { lists.pending = nil }
                return lists.pending
            }) else { return }
            model.apply(lists: update)
        }
    }

    nonisolated func onIncomingMessage(message: IncomingMessage) {
        deliver { $0.apply(incoming: message) }
    }

    nonisolated func onEncryptionChanged(accountId: AccountId, status: EncryptionStatus) {
        deliver { $0.apply(encryption: status, account: accountId) }
    }

    nonisolated func onVerificationRequest(accountId: AccountId, peer: VerificationPeer) {
        deliver { $0.apply(verificationRequest: peer, account: accountId) }
    }
}
