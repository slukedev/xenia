import Testing
@testable import Xenia

/// The tests run inside the app: it must stay empty, or the real accounts open behind them.
struct TestHostTests {
    @Test("The app knows it is hosting the tests")
    func knowsItHostsTests() {
        #expect(AppEnvironment.isHostingTests)
    }

    @Test("Hosting the tests, the app never makes its model, so no account opens")
    func neverMadeAModel() {
        #expect(XeniaAppDelegate.model == nil)
    }
}
