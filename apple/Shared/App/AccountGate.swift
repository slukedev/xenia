import Foundation
import Synchronization
import XeniaCore

/// Opens for each account once it has been restored. Photos and actions asked for while the
/// saved list is showing wait here instead of failing. A cancelled wait (a conversation closed
/// meanwhile) ends at once, so check `Task.isCancelled` after waiting.
@MainActor
final class AccountGate {
    /// The accounts as last reported; nil until the core has said.
    private var accounts: [AccountId: AccountState]?

    private nonisolated struct Waiter: Sendable {
        let account: AccountId?
        let continuation: CheckedContinuation<Void, Never>
    }

    /// Locked rather than on the main actor: cancellation removes a waiter from any thread.
    private nonisolated let waiters = Mutex<[UUID: Waiter]>([:])

    /// Waits until `account` is signed in or known not to be (signed out, removed). Without an
    /// account, until every account has settled.
    func wait(for account: AccountId? = nil) async {
        if isSettled(account) || Task.isCancelled { return }
        let id = UUID()
        await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                let cancelled = waiters.withLock { waiters in
                    if Task.isCancelled { return true }
                    waiters[id] = Waiter(account: account, continuation: continuation)
                    return false
                }
                if cancelled { continuation.resume() }
            }
        } onCancel: {
            waiters.withLock { $0.removeValue(forKey: id) }?.continuation.resume()
        }
    }

    /// Whether an action on `account` can run now.
    func isOpen(_ account: AccountId) -> Bool {
        accounts?[account] == .signedIn
    }

    func update(_ accounts: [AccountInfo]) {
        self.accounts = Dictionary(accounts.map { ($0.id, $0.state) }, uniquingKeysWith: { first, _ in first })
        let ready = waiters.withLock { waiters in
            let settled = waiters.filter { isSettled($0.value.account) }
            for key in settled.keys { waiters[key] = nil }
            return settled.values.map(\.continuation)
        }
        ready.forEach { $0.resume() }
    }

    /// Everything removed (the last account, or the process going away): nobody waits.
    func close() {
        accounts = [:]
        let waiting = waiters.withLock { waiters in
            defer { waiters = [:] }
            return waiters.values.map(\.continuation)
        }
        waiting.forEach { $0.resume() }
    }

    private func isSettled(_ account: AccountId?) -> Bool {
        guard let accounts else { return false }
        guard let account else { return !accounts.values.contains(.restoring) }
        guard let state = accounts[account] else { return true }
        return state != .restoring
    }
}
