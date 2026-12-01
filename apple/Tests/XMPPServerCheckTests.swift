import Foundation
import XeniaCore
import Testing
@testable import Xenia

@Suite("XMPP server check")
struct XMPPServerCheckTests {
    @Test("A server that answered it can't be used blocks signing in; one out of reach doesn't")
    func serverCheckStates() {
        let domain = "example.org"
        #expect(XMPPSignInModel.checkState(for: .ready(canSignUp: true), domain: domain) == .ready)
        #expect(XMPPSignInModel.checkState(for: .ready(canSignUp: false), domain: domain) == .ready)
        #expect(XMPPSignInModel.checkState(for: .invalidAddress, domain: domain) == .idle)
        for refused in [XmppServerCheck.notAServer, .certificateInvalid, .insecure] {
            guard case .problem(let message, let blocks) = XMPPSignInModel.checkState(for: refused, domain: domain) else {
                Issue.record("\(refused) should be a problem")
                continue
            }
            #expect(blocks && !message.isEmpty)
        }
        guard case .problem(let message, let blocks) = XMPPSignInModel.checkState(for: .unreachable, domain: domain) else {
            Issue.record("unreachable should be a problem")
            return
        }
        #expect(!blocks && message.contains(domain))
    }
}
