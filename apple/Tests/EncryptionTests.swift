import Foundation
import XeniaCore
import Testing
@testable import Xenia

@Suite("Encryption")
struct EncryptionTests {
    private func identity(_ owner: String, _ device: String, _ trust: IdentityTrust, mine: Bool = false, active: Bool = true) -> EncryptionIdentity {
        EncryptionIdentity(owner: owner, deviceId: device, fingerprint: "AB", trust: trust, isMine: mine, isActive: active)
    }

    @Test("Fingerprints read in groups of eight, whatever spacing or case they arrive in")
    func fingerprints() {
        let groups = EncryptionCopy.fingerprintGroups("015DDA9F CEABDEEF 00074b28:0d3d0e57 12834c75c569f6eb 4a758da7 b2221019")
        #expect(groups == ["015dda9f", "ceabdeef", "00074b28", "0d3d0e57", "12834c75", "c569f6eb", "4a758da7", "b2221019"])
        #expect(EncryptionCopy.fingerprintGroups("abc") == ["abc"])
        #expect(EncryptionCopy.fingerprintGroups("") == [])
    }

    @Test("A person's devices read as one word: a new device first, then whether all trusted ones are verified")
    func summary() {
        #expect(EncryptionCopy.summary([]) == .noDevices)
        #expect(EncryptionCopy.summary([identity("m", "1", .verified), identity("m", "2", .needsDecision)]) == .newDevice)
        #expect(EncryptionCopy.summary([identity("m", "1", .verified), identity("m", "2", .distrusted)]) == .verified)
        #expect(EncryptionCopy.summary([identity("m", "1", .verified), identity("m", "2", .undecided)]) == .notVerified)
        #expect(EncryptionCopy.summary([identity("m", "1", .distrusted)]) == .notTrusted)
        // A device that stopped receiving messages doesn't count.
        #expect(EncryptionCopy.summary([identity("m", "1", .verified), identity("m", "2", .undecided, active: false)]) == .verified)
    }

    @Test("Devices arrange as this device, my others, then each person's, each device once")
    func arrangement() {
        let arranged = DeviceArrangement([
            identity("me", "7", .verified, mine: true),
            identity("me", "7", .verified, mine: true),
            identity("me", "8", .undecided, mine: true),
            identity("me", "9", .undecided, mine: true, active: false),
            identity("bob", "1", .needsDecision, active: false),
            identity("amy", "2", .verified),
            identity("bob", "3", .undecided),
            identity("amy", "4", .undecided, active: false),
        ])
        #expect(arranged.thisDevice?.deviceId == "7")
        #expect(arranged.myOtherDevices.map(\.deviceId) == ["8"])
        #expect(arranged.others.map(\.owner) == ["bob", "amy"])
        #expect(arranged.others.first?.devices.map(\.deviceId) == ["1", "3"])
        #expect(arranged.otherDevices.map(\.deviceId) == ["1", "3", "2"])
    }

    @Test("OMEMO is named with its version under the lock")
    func protocolNames() {
        #expect(EncryptionCopy.protocolName(.omemo2) == "OMEMO 2")
        #expect(EncryptionCopy.protocolName(.omemo) == "OMEMO 0.3")
        #expect(EncryptionCopy.protocolName(.megolm) == "Megolm")
    }

    @Test("The header's lock is closed when encrypted, slashed when known not to be, and absent while unknown")
    func lock() {
        #expect(EncryptionLock(.encrypted(protocol: .omemo))?.isClosed == true)
        #expect(EncryptionLock(.encrypted(protocol: .omemo2))?.isClosed == true)
        #expect(EncryptionLock(.notEncrypted)?.isClosed == false)
        #expect(EncryptionLock(.unavailable)?.isClosed == false)
        #expect(EncryptionLock(.unknown) == nil)
        #expect(EncryptionLock(nil) == nil)
    }
}

@Suite("Verification")
@MainActor
struct VerificationTests {
    @Test("The Verify card shows only while this device is unverified and a backup holds older messages")
    func card() {
        #expect(VerifyDeviceBanner.wouldShow(EncryptionStatus(backup: .needsKey, isDeviceVerified: false)))
        #expect(VerifyDeviceBanner.wouldShow(EncryptionStatus(backup: .on, isDeviceVerified: false)))
        #expect(!VerifyDeviceBanner.wouldShow(EncryptionStatus(backup: .on, isDeviceVerified: true)))
        #expect(!VerifyDeviceBanner.wouldShow(EncryptionStatus(backup: .off, isDeviceVerified: false)))
        #expect(!VerifyDeviceBanner.wouldShow(EncryptionStatus(backup: .checking, isDeviceVerified: false)))
    }

    @Test("Verifying this device offers the recovery key while waiting or after it stopped, never mid-comparison")
    func recoveryKeyOffer() {
        let waiting = VerificationModel(kind: .thisDevice, accountID: "a")
        #expect(waiting.offersRecoveryKey)
        waiting.apply(.compare(emojis: [], decimals: [1, 2, 3]))
        #expect(!waiting.offersRecoveryKey)

        let stopped = VerificationModel(kind: .thisDevice, accountID: "a")
        stopped.apply(.ended(reason: .timedOut))
        #expect(stopped.offersRecoveryKey)

        let person = VerificationModel(kind: .person(userID: "@m:x", name: "Maya"), accountID: "a")
        #expect(!person.offersRecoveryKey)
    }

    @Test("Switching to the recovery key stops the emoji request quietly: its ending doesn't replace the key step")
    func recoveryKeySwitch() {
        let verification = VerificationModel(kind: .thisDevice, accountID: "a")
        verification.apply(.requested)
        verification.useRecoveryKey()
        #expect(verification.isUsingRecoveryKey)
        #expect(verification.state == nil)
        verification.apply(.ended(reason: .cancelledHere))
        #expect(verification.state == nil)
        verification.cancel()
        #expect(verification.state == nil)
    }

    @Test("The first ending stands")
    func firstEnding() {
        let verification = VerificationModel(kind: .thisDevice, accountID: "a")
        verification.cancel()
        verification.apply(.ended(reason: .declined))
        #expect(verification.state == .ended(reason: .cancelledHere))
    }

    @Test("A request the other device withdrew reads as cancelled there, one I asked for as declined")
    func endedWords() {
        #expect(SettingsCopy.ended(.declined, isIncoming: true) == String(localized: "It was cancelled on the other device."))
        #expect(SettingsCopy.ended(.declined) == String(localized: "It was declined on the other device."))
    }
}
