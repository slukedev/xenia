import Testing
@testable import Xenia

struct PushRegistrarTests {
    @Test("A token the servers just took isn't sent again, but is once ten minutes pass or the token changes")
    func registrationStaysFreshBriefly() {
        let start = ContinuousClock.now
        let registration = PushRegistrar.Registration(key: "abc", at: start)

        #expect(registration.covers("abc", now: start))
        #expect(registration.covers("abc", now: start.advanced(by: .seconds(9 * 60 + 59))))
        #expect(!registration.covers("abc", now: start.advanced(by: .seconds(10 * 60))))
        #expect(!registration.covers("abc", now: start.advanced(by: .seconds(60 * 60))))
        #expect(!registration.covers("def", now: start))
    }

    @Test("A registration whose refresh failed is sent again at once")
    func failedRefreshIsRetried() {
        let start = ContinuousClock.now
        let registration = PushRegistrar.Registration(key: "abc", at: nil)

        #expect(!registration.covers("abc", now: start))
        #expect(!registration.covers("def", now: start))
    }
}
