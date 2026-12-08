import Foundation
import XeniaCore
import Testing
@testable import Xenia

@Suite("Sending device trust")
struct SenderTrustTests {
    @Test("Only messages from devices that aren't trusted carry a mark, and each says why")
    func senderDeviceMarks() {
        for quiet in [SenderTrust.notApplicable, .verified, .trusted] {
            #expect(EncryptionCopy.senderDevice(quiet) == nil)
        }
        let marked = [SenderTrust.unverified, .untrusted, .unknown].compactMap(EncryptionCopy.senderDevice)
        #expect(marked.count == 3)
        #expect(Set(marked).count == 3)
        #expect(marked.allSatisfy { !$0.isEmpty })
    }
}
