import Foundation
import Observation
import XeniaCore

/// One verification with another device or person, from request to done, as the sheet shows it.
@Observable
final class VerificationModel: Identifiable {
    enum Kind: Equatable {
        /// Ask my other devices to verify this one.
        case thisDevice
        /// Ask one of my other devices, by ID.
        case session(deviceID: String, name: String)
        /// Ask someone else, through our chat.
        case person(userID: String, name: String)
        /// Someone asked this device.
        case incoming(VerificationPeer)
    }

    let id = UUID()
    let kind: Kind
    /// The Matrix account verifying.
    let accountID: AccountId
    /// Where the sheet shows: the Settings window, or the main window (Mac).
    let fromSettings: Bool

    /// For a request from someone else: their name, when a chat with them is known.
    var requesterName: String?

    private(set) var state: VerificationState?
    private(set) var peer: VerificationPeer?
    private(set) var isWorking = false
    var errorMessage: String?
    /// Why it couldn't start, said on the sheet in place of the generic ending.
    private(set) var startFailure: String?

    @ObservationIgnored private var verification: Verification?
    /// Cancelled before the core handed back the verification: cancel it as soon as it does.
    @ObservationIgnored private var cancelRequested = false
    @ObservationIgnored private weak var model: AppModel?

    init(kind: Kind, accountID: AccountId, fromSettings: Bool = false) {
        self.kind = kind
        self.accountID = accountID
        self.fromSettings = fromSettings
        if case .incoming(let peer) = kind {
            self.peer = peer
            state = .incoming
        }
    }

    var isIncoming: Bool {
        if case .incoming = kind { true } else { false }
    }

    var isFinished: Bool {
        switch state {
        case .done?, .ended?: true
        default: false
        }
    }

    /// Who it's with, for the sheet's words.
    var target: SettingsCopy.VerificationTarget {
        switch kind {
        case .thisDevice: return .anyDevice
        case .session(_, let name): return .device(name)
        case .person(_, let name): return .person(name)
        case .incoming(let peer):
            if !peer.isSelf { return .person(requesterName ?? peer.userId) }
            return peer.deviceName.map { .device($0) } ?? .anyDevice
        }
    }

    func start(model: AppModel) async {
        guard verification == nil else { return }
        self.model = model
        let events = VerificationEvents()
        events.verification = self
        do {
            guard let matrix = model.matrix(accountID) else { throw XeniaError.UnknownAccount }
            let started: Verification = switch kind {
            case .thisDevice:
                try await matrix.verifyThisDevice(listener: events)
            case .session(let deviceID, _):
                try await matrix.verifySession(deviceId: deviceID, listener: events)
            case .person(let userID, _):
                try await matrix.verifyPerson(userId: userID, listener: events)
            case .incoming(let peer):
                try await matrix.incomingVerification(userId: peer.userId, flowId: peer.flowId, listener: events)
            }
            verification = started
            if cancelRequested {
                await started.cancel()
                return
            }
            if peer == nil || peer?.deviceName == nil { peer = started.peer() }
            if state == nil { state = .requested }
        } catch {
            // Already left for the recovery key, or cancelled: that screen stays.
            guard !isUsingRecoveryKey, !cancelRequested else { return }
            startFailure = Copy.error(error)
            state = .ended(reason: .other)
        }
    }

    func apply(_ new: VerificationState) {
        // The first ending stands: a cancel here is reported back by the core afterwards. The
        // emoji request a recovery key replaced ends quietly too.
        guard !isFinished, !isUsingRecoveryKey else { return }
        state = new
        // Either side's badge in the device list changes.
        if case .done = new { model?.refreshDevices(for: accountID) }
    }

    // Each step shows at once; the core's report confirms it a moment later.
    func accept() { act(showing: .starting) { try await $0.accept() } }

    func confirm() { act(showing: .confirmed) { try await $0.confirm() } }

    func mismatch() { act { try await $0.mismatch() } }

    // MARK: Recovery key

    /// Verifying this device with the recovery key instead of another device.
    private(set) var isUsingRecoveryKey = false

    var offersRecoveryKey: Bool {
        guard case .thisDevice = kind, !isUsingRecoveryKey else { return false }
        switch state {
        case nil, .requested?, .ended?: return true
        default: return false
        }
    }

    /// Stops asking other devices and asks for the recovery key instead.
    func useRecoveryKey() {
        if !isFinished {
            if let verification { Task { await verification.cancel() } } else { cancelRequested = true }
        }
        errorMessage = nil
        startFailure = nil
        isUsingRecoveryKey = true
        state = nil
    }

    func unlock(with key: String) {
        guard !isWorking, let matrix = model?.matrix(accountID) else { return }
        isWorking = true
        Task {
            defer { isWorking = false }
            do {
                try await matrix.recover(recoveryKey: key)
                state = .done
                model?.refreshDevices(for: accountID)
            } catch {
                errorMessage = Copy.error(error)
            }
        }
    }

    /// Stops a verification still in progress (closing the sheet does this too).
    func cancel() {
        guard !isFinished, !isUsingRecoveryKey else { return }
        state = .ended(reason: .cancelledHere)
        guard let verification else {
            cancelRequested = true
            return
        }
        Task { await verification.cancel() }
    }

    /// `showing` appears at once and goes back if the step fails, unless the core moved on.
    private func act(showing optimistic: VerificationState? = nil, _ work: @escaping (Verification) async throws -> Void) {
        guard let verification, !isWorking else { return }
        let before = state
        if let optimistic { state = optimistic }
        isWorking = true
        Task {
            defer { isWorking = false }
            do {
                try await work(verification)
            } catch {
                errorMessage = Copy.error(error)
                if let optimistic, state == optimistic { state = before }
            }
        }
    }
}

/// Receives a verification's steps on the core's threads and applies them on the main thread.
final class VerificationEvents: VerificationListener, @unchecked Sendable {
    nonisolated(unsafe) weak var verification: VerificationModel?

    nonisolated init() {}

    nonisolated func onState(state: VerificationState) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated { self.verification?.apply(state) }
        }
    }
}
