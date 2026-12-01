import Testing
import XeniaCore
@testable import Xenia

@Suite("Account gate")
struct AccountGateTests {
    private static func account(_ id: String, _ state: AccountState) -> AccountInfo {
        AccountInfo(
            id: id, network: .matrix, name: "", title: id, color: 0, symbol: "", categoryId: nil, address: nil, server: nil,
            displayName: nil, avatarUrl: nil, deviceId: nil, state: state, connection: .connected,
            capabilities: networkCapabilities(network: .matrix)
        )
    }

    @Test("A cancelled wait ends without the account opening", .timeLimit(.minutes(1)))
    func cancelledWait() async {
        let gate = AccountGate()
        let waiting = Task { await gate.wait(for: "a") }
        await Task.yield()
        waiting.cancel()
        await waiting.value
        #expect(!gate.isOpen("a"))
    }

    @Test("A wait for one account ends when that account is back, not another", .timeLimit(.minutes(1)))
    func perAccount() async {
        let gate = AccountGate()
        gate.update([Self.account("a", .restoring), Self.account("b", .restoring)])
        let waiting = Task { await gate.wait(for: "a"); return gate.isOpen("a") }
        await Task.yield()
        gate.update([Self.account("a", .restoring), Self.account("b", .signedIn)])
        #expect(!gate.isOpen("a"))
        gate.update([Self.account("a", .signedIn), Self.account("b", .signedIn)])
        #expect(await waiting.value)
    }

    @Test("Signed out or removed, an account's waits end, and its actions don't run", .timeLimit(.minutes(1)))
    func settledWithoutOpening() async {
        let gate = AccountGate()
        gate.update([Self.account("a", .restoring), Self.account("b", .restoring)])
        let signedOut = Task { await gate.wait(for: "a") }
        let removed = Task { await gate.wait(for: "b") }
        await Task.yield()
        gate.update([Self.account("a", .signedOut(reason: .sessionRevoked))])
        await signedOut.value
        await removed.value
        #expect(!gate.isOpen("a"))
        #expect(!gate.isOpen("b"))
    }

    @Test("Without an account, a wait ends once every account has settled", .timeLimit(.minutes(1)))
    func everyAccount() async {
        let gate = AccountGate()
        let waiting = Task { await gate.wait() }
        await Task.yield()
        gate.update([Self.account("a", .signedIn), Self.account("b", .restoring)])
        gate.update([Self.account("a", .signedIn), Self.account("b", .signedOut(reason: nil))])
        await waiting.value
        #expect(gate.isOpen("a"))
    }
}
