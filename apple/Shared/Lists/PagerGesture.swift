import CoreGraphics
import Foundation

/// One scroll event as the account pages see it: the trackpad's phases and the movement, in
/// points, with the event's own timestamp.
nonisolated struct PagerScroll: Sendable, Equatable {
    enum Phase: Sendable { case none, mayBegin, began, changed, ended, cancelled }
    enum Momentum: Sendable { case none, began, changed, ended }

    var phase: Phase
    var momentum: Momentum = .none
    var dx: CGFloat = 0
    var dy: CGFloat = 0
    var time: TimeInterval
    /// Over the pages, when the swipe started there.
    var isInside = true
}

/// The account pages' two-finger swipe, apart from AppKit so every sequence a trackpad sends can
/// be tested. A swipe that starts mostly sideways is the pages': it tracks one to one, and on
/// release lands on a page with a spring that starts at the swipe's own speed, the system's
/// momentum swallowed. One that starts mostly up or down is the list's, untouched. Every way a
/// swipe can end (lifted, cancelled, momentum, a new swipe, silence, the window going away)
/// ends on a page.
nonisolated struct PagerGesture {
    enum Decision: Equatable {
        /// The event goes on to the list.
        case pass
        /// The pages took it.
        case consume
        /// Kept back until the swipe shows which way it's going.
        case hold
        /// The held events, then this one, go to the list after all.
        case replay
    }

    /// What a swipe gone quiet came to.
    enum Stall: Equatable {
        case none
        /// The pages land; the swipe moving again picks them up where they are.
        case landed
        /// It never went far enough to say which way: the held events go to the list.
        case flush
    }

    private enum Mode {
        case idle
        case undecided(travel: CGVector, since: TimeInterval)
        case paging(start: Int)
        /// A paging swipe that went quiet without lifting: the pages are landing, and the rest
        /// of the swipe is still theirs.
        case stalled(start: Int)
        case scrolling
    }

    private(set) var count: Int
    var width: CGFloat
    /// Displayed position, in pages.
    private(set) var position: CGFloat = 0
    /// The page it rests on or is heading for.
    private(set) var target = 0

    private var mode = Mode.idle
    private var unclamped: CGFloat = 0
    private var tracker = PagerVelocity()
    private var swallowsMomentum = false
    private var lastEvent: TimeInterval = 0
    private var settle: (from: CGFloat, velocity: CGFloat, start: TimeInterval)?
    /// Fingers resting on the trackpad stopped a landing where it was.
    private var isCaught = false

    /// Gone this long without an event, a swipe the pages hold lands.
    static let stall: TimeInterval = 0.5
    /// How far a swipe moves before it's clear which way it's going.
    static let decidingTravel: CGFloat = 4

    init(count: Int, width: CGFloat, page: Int = 0) {
        self.count = count
        self.width = width
        target = Self.clamp(page, count)
        position = CGFloat(target)
    }

    var isTracking: Bool {
        if case .paging = mode { true } else { false }
    }

    /// A swipe that could go quiet without lifting: paging, or still deciding.
    var watchesForStall: Bool {
        switch mode {
        case .paging, .undecided: true
        case .idle, .stalled, .scrolling: false
        }
    }

    var isSettling: Bool { settle != nil }
    var isMoving: Bool { isSettling || isTracking || isCaught }

    /// The page nearest the middle.
    var nearest: Int { Self.clamp(Int(position.rounded()), count) }

    // MARK: Changes from outside

    mutating func setCount(_ count: Int) {
        self.count = count
        if target >= count || CGFloat(target) != position && !isMoving { jump(to: target) }
    }

    /// Straight to a page, as the keyboard goes.
    mutating func jump(to page: Int) {
        settle = nil
        isCaught = false
        if isTracking { mode = .idle }
        target = Self.clamp(page, count)
        position = CGFloat(target)
    }

    /// Slides to a page, from wherever it is and as fast as it's already going.
    mutating func select(_ page: Int, at time: TimeInterval) {
        let speed = settleState(at: time)?.velocity ?? 0
        isCaught = false
        if isTracking { mode = .idle }
        target = Self.clamp(page, count)
        settle = (position, speed, time)
    }

    /// The window lost focus or the pages went away mid-swipe: land now.
    mutating func cancel(at time: TimeInterval) {
        if isTracking {
            release(at: time)
        } else if case .stalled = mode {
            mode = .idle
        } else {
            mode = .idle
            releaseCatch(at: time)
        }
    }

    /// A swipe the pages hold that's gone quiet lands as if lifted.
    @discardableResult
    mutating func finishIfStalled(at time: TimeInterval) -> Stall {
        guard time - lastEvent >= Self.stall else { return .none }
        switch mode {
        case .paging(let start):
            release(at: time)
            mode = .stalled(start: start)
            return .landed
        case .undecided:
            mode = .idle
            releaseCatch(at: time)
            return .flush
        case .idle, .stalled, .scrolling:
            return .none
        }
    }

    /// Moves the landing on to `time`; false once it rests.
    @discardableResult
    mutating func advance(to time: TimeInterval) -> Bool {
        guard let now = settleState(at: time) else { return false }
        if PagerPhysics.isSettled(position: now.position, velocity: now.velocity, target: CGFloat(target)) {
            position = CGFloat(target)
            settle = nil
            return false
        }
        position = now.position
        return true
    }

    // MARK: Events

    mutating func handle(_ event: PagerScroll) -> Decision {
        guard count > 1 else { return .pass }
        if event.momentum != .none {
            guard swallowsMomentum else { return .pass }
            if event.momentum == .ended { swallowsMomentum = false }
            return .consume
        }
        lastEvent = event.time
        switch event.phase {
        case .mayBegin:
            if event.isInside { catchSettle(at: event.time) }
            return .pass
        case .began:
            swallowsMomentum = false
            if isTracking { release(at: event.time) }
            if event.isInside {
                catchSettle(at: event.time)
                mode = .undecided(travel: .zero, since: event.time)
            } else {
                mode = .idle
            }
        case .none, .changed, .ended, .cancelled:
            break
        }
        let ends = event.phase == .ended || event.phase == .cancelled
        switch mode {
        case .idle, .scrolling:
            if ends {
                mode = .idle
                releaseCatch(at: event.time)
            }
            return .pass
        case .undecided(var travel, let since):
            travel.dx += event.dx
            travel.dy += event.dy
            if ends {
                mode = .idle
                releaseCatch(at: event.time)
                return .replay
            }
            if hypot(travel.dx, travel.dy) < Self.decidingTravel {
                mode = .undecided(travel: travel, since: since)
                return .hold
            }
            guard abs(travel.dx) > abs(travel.dy) else {
                mode = .scrolling
                releaseCatch(at: event.time)
                return .replay
            }
            let start = isCaught ? target : nearest
            isCaught = false
            settle = nil
            unclamped = position
            tracker.reset()
            tracker.add(unclamped, at: since)
            mode = .paging(start: start)
            track(travel.dx, at: event.time)
            return .consume
        case .paging:
            if ends {
                release(at: event.time)
            } else {
                track(event.dx, at: event.time)
            }
            return .consume
        case .stalled(let start):
            switch event.phase {
            case .changed:
                resume(from: start, at: event.time)
                track(event.dx, at: event.time)
                return .consume
            case .ended, .cancelled:
                mode = .idle
                return .consume
            case .none, .mayBegin, .began:
                mode = .idle
                return .pass
            }
        }
    }

    private mutating func resume(from start: Int, at time: TimeInterval) {
        if let now = settleState(at: time) { position = now.position }
        settle = nil
        swallowsMomentum = false
        unclamped = position
        tracker.reset()
        tracker.add(unclamped, at: time)
        mode = .paging(start: start)
    }

    private mutating func track(_ dx: CGFloat, at time: TimeInterval) {
        guard width > 0 else { return }
        unclamped -= dx / width
        tracker.add(unclamped, at: time)
        position = PagerPhysics.rubberBand(unclamped, count: count)
    }

    private mutating func release(at time: TimeInterval) {
        guard case .paging(let start) = mode else { return }
        mode = .idle
        swallowsMomentum = true
        let speed = min(max(tracker.velocity, -8), 8)
        target = PagerPhysics.target(position: position, velocity: speed, from: start, count: count, width: width)
        // Past an edge the band pulls back on its own; the swipe's speed would only fight it.
        let inBand = unclamped < 0 || unclamped > CGFloat(count - 1)
        settle = (position, inBand ? 0 : speed, time)
    }

    private mutating func catchSettle(at time: TimeInterval) {
        guard let now = settleState(at: time) else { return }
        position = now.position
        settle = nil
        isCaught = true
    }

    private mutating func releaseCatch(at time: TimeInterval) {
        guard isCaught else { return }
        isCaught = false
        settle = (position, 0, time)
    }

    private func settleState(at time: TimeInterval) -> (position: CGFloat, velocity: CGFloat)? {
        settle.map {
            PagerPhysics.spring(position: $0.from, velocity: $0.velocity, target: CGFloat(target), time: max(0, time - $0.start))
        }
    }

    private static func clamp(_ page: Int, _ count: Int) -> Int {
        min(max(page, 0), max(count - 1, 0))
    }
}
