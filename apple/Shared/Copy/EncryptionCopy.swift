import Foundation
import XeniaCore

/// The words for a conversation's encryption: its devices, their fingerprints and trust.
enum EncryptionCopy {
    static let title = String(localized: "Encryption")
    static let devices = String(localized: "Devices")
    static let myDevices = String(localized: "My Devices")
    static let thisDevice = String(localized: "This Device")
    static let toggle = String(localized: "End-to-End Encryption")
    static let accept = String(localized: "Accept", comment: "Trusts a new encryption device without verifying it")
    static let verify = String(localized: "Verify")
    static let verifyEllipsis = String(localized: "Verify…")
    static let dontTrust = String(localized: "Don’t Trust", comment: "Refuses an encryption device: messages aren't encrypted for it")
    static let trust = String(localized: "Trust", comment: "Takes back refusing an encryption device")
    static let removeVerification = String(localized: "Remove Verification")
    static let verifyTitle = String(localized: "Verify This Device?")
    static let verifyMessage = String(localized: "Verify only if this fingerprint matches the one on the device.")
    static let turnOffTitle = String(localized: "Turn Off Encryption?")
    static let turnOffMessage = String(localized: "New messages here can be read by the servers they pass through.")
    static let turnOff = String(localized: "Turn Off")
    static let loadFailed = String(localized: "Couldn’t Load Devices")
    static let newDevicesFooter = String(localized: "Your message sends once you’ve decided.")
    static let waitingToUnlockHelp = String(localized: "This device doesn’t have this message’s key yet. It unlocks when the key arrives.")
    static let undecryptableHelp = String(localized: "This message wasn’t encrypted for this device. Read it on the device it was sent to.")

    static func devicesOf(_ name: String) -> String {
        String(localized: "\(name)’s Devices", comment: "A person's encryption devices")
    }

    static func device(_ id: String) -> String {
        String(localized: "Device \(id)", comment: "An encryption device, by its number")
    }

    static func newDevices(_ count: Int) -> String {
        String(inflecting: "^[\(count) New Device](inflect: true)")
    }

    static func trust(_ trust: IdentityTrust) -> String {
        switch trust {
        case .verified: String(localized: "Verified")
        case .undecided: String(localized: "Not Verified")
        case .distrusted: String(localized: "Not Trusted")
        case .needsDecision: String(localized: "New Device")
        }
    }

    // MARK: Protocol

    /// What a conversation's messages are encrypted with, under the lock. OMEMO is named with
    /// its version, since a conversation can use either.
    static func protocolName(_ value: EncryptionProtocol) -> String {
        switch value {
        case .omemo: String(localized: "OMEMO 0.3", comment: "The older version of XMPP's encryption protocol")
        case .omemo2, .megolm: AccountsCopy.protocolName(value)
        }
    }

    /// Why a conversation uses the older OMEMO.
    static let olderProtocolNote = String(localized: "A device here doesn’t support OMEMO 2.")

    // MARK: The device a message came from

    /// What the mark beside a message says, for VoiceOver and the pointer; `nil` when the
    /// sending device needs no mark.
    static func senderDevice(_ trust: SenderTrust) -> String? {
        switch trust {
        case .unverified: String(localized: "Sent from an unverified device")
        case .untrusted: String(localized: "Sent from an untrusted device")
        case .unknown: String(localized: "Sent from an unknown device")
        case .notEncrypted: String(localized: "Not encrypted")
        case .notApplicable, .verified, .trusted: nil
        }
    }

    // MARK: How someone's devices stand

    enum Summary: Equatable {
        case noDevices, newDevice, verified, notVerified, notTrusted
    }

    /// One word for a set of devices: a new one needing a decision comes first, then whether
    /// every device still trusted is verified.
    static func summary(_ identities: [EncryptionIdentity]) -> Summary {
        let shown = identities.filter { $0.isActive || $0.trust == .needsDecision }
        guard !shown.isEmpty else { return .noDevices }
        if shown.contains(where: { $0.trust == .needsDecision }) { return .newDevice }
        let trusted = shown.filter { $0.trust != .distrusted }
        guard !trusted.isEmpty else { return .notTrusted }
        return trusted.allSatisfy { $0.trust == .verified } ? .verified : .notVerified
    }

    static func summaryText(_ summary: Summary) -> String {
        switch summary {
        case .noDevices: String(localized: "None", comment: "A person with no encryption devices")
        case .newDevice: trust(.needsDecision)
        case .verified: trust(.verified)
        case .notVerified: trust(.undecided)
        case .notTrusted: trust(.distrusted)
        }
    }

    // MARK: Fingerprints

    /// Groups of eight lowercase hex digits, for reading aloud and comparing, as Conversations
    /// shows them.
    static func fingerprintGroups(_ fingerprint: String) -> [String] {
        let hex = Array(fingerprint.lowercased().filter(\.isHexDigit))
        return stride(from: 0, to: hex.count, by: 8).map { String(hex[$0..<min($0 + 8, hex.count)]) }
    }

    /// For VoiceOver: each group read character by character would be endless; groups read as
    /// words, with pauses.
    static func fingerprintSpoken(_ fingerprint: String) -> String {
        fingerprintGroups(fingerprint).joined(separator: ", ")
    }
}

/// A conversation's devices arranged for the screen: mine first (this device on top), then
/// each other person's, in the order the core gave them. A device listed twice shows once.
struct DeviceArrangement: Equatable {
    struct Owner: Equatable, Identifiable {
        let owner: String
        let devices: [EncryptionIdentity]
        var id: String { owner }
    }

    var thisDevice: EncryptionIdentity?
    var myOtherDevices: [EncryptionIdentity] = []
    var others: [Owner] = []

    /// The core lists this device first among mine. Inactive devices no one has to decide on
    /// are left out: they've stopped receiving messages.
    init(_ identities: [EncryptionIdentity]) {
        var seen = Set<String>()
        var owners: [String] = []
        var byOwner: [String: [EncryptionIdentity]] = [:]
        for identity in identities {
            guard seen.insert(identity.owner + "\n" + identity.deviceId).inserted else { continue }
            if identity.isMine {
                if thisDevice == nil {
                    thisDevice = identity
                } else if identity.isActive || identity.trust == .needsDecision {
                    myOtherDevices.append(identity)
                }
                continue
            }
            guard identity.isActive || identity.trust == .needsDecision else { continue }
            if byOwner[identity.owner] == nil { owners.append(identity.owner) }
            byOwner[identity.owner, default: []].append(identity)
        }
        others = owners.map { Owner(owner: $0, devices: byOwner[$0] ?? []) }
    }

    /// Everyone else's devices, for the summary.
    var otherDevices: [EncryptionIdentity] { others.flatMap(\.devices) }
}
