import CoreGraphics
import Foundation
import Testing
@testable import Xenia

@Suite("Account pages")
struct PagerPhysicsTests {
    @Test("Between the ends a swipe tracks one to one; past them it gives less and less")
    func rubberBand() {
        #expect(PagerPhysics.rubberBand(1.37, count: 3) == 1.37)
        var previous: CGFloat = 0
        for step in 1...40 {
            let drag = CGFloat(step) / 10
            let before = PagerPhysics.rubberBand(-drag, count: 3)
            let after = PagerPhysics.rubberBand(2 + drag, count: 3) - 2
            #expect(abs(before + after) < 1e-9)
            #expect(after > previous)
            #expect(after < drag)
            #expect(after < 1)
            previous = after
        }
    }

    @Test("A slow release lands on the nearest page; a flick goes on to the next however little it moved")
    func landing() {
        #expect(PagerPhysics.target(position: 0.4, velocity: 0.2, from: 0, count: 3) == 0)
        #expect(PagerPhysics.target(position: 0.6, velocity: -0.2, from: 0, count: 3) == 1)
        #expect(PagerPhysics.target(position: 0.08, velocity: 3, from: 0, count: 3) == 1)
        #expect(PagerPhysics.target(position: 1.9, velocity: -3, from: 2, count: 3) == 1)
    }

    @Test("One page per swipe at most, and never past the first or last", arguments: [
        (position: CGFloat(0.95), velocity: CGFloat(8), start: 0, expected: 1),
        (position: 5.3, velocity: 6, start: 5, expected: 5),
        (position: -0.3, velocity: -6, start: 0, expected: 0),
        (position: 3.6, velocity: 0, start: 2, expected: 3),
    ])
    func limits(position: CGFloat, velocity: CGFloat, start: Int, expected: Int) {
        #expect(PagerPhysics.target(position: position, velocity: velocity, from: start, count: 6) == expected)
    }

    @Test("The landing settles quickly, without overshooting from rest, and a flick's speed carries into it")
    func spring() {
        var previous: CGFloat = 0
        for frame in 1...60 {
            let now = PagerPhysics.spring(position: 0, velocity: 0, target: 1, time: Double(frame) / 120)
            #expect(now.position >= previous)
            #expect(now.position <= 1)
            previous = now.position
        }
        let landed = PagerPhysics.spring(position: 0.3, velocity: 4, target: 1, time: 0.6)
        #expect(PagerPhysics.isSettled(position: landed.position, velocity: landed.velocity, target: 1))
        let still = PagerPhysics.spring(position: 0.3, velocity: 0, target: 1, time: 0.05)
        let flicked = PagerPhysics.spring(position: 0.3, velocity: 4, target: 1, time: 0.05)
        #expect(flicked.position > still.position)
    }

    @Test("A swipe's speed comes from its last moments, so pausing before lifting stops a flick")
    func velocity() {
        var tracker = PagerVelocity()
        for frame in 0...30 { tracker.add(CGFloat(frame) * 0.02, at: Double(frame) / 120) }
        #expect(abs(tracker.velocity - 2.4) < 0.001)
        for frame in 31...50 { tracker.add(0.6, at: Double(frame) / 120) }
        #expect(tracker.velocity == 0)
        tracker.reset()
        #expect(tracker.velocity == 0)
    }

    @Test("Next and previous account wrap around the ends; one account has nowhere to go")
    func neighbors() {
        #expect(PagerPhysics.neighbor(of: 2, by: 1, count: 3) == 0)
        #expect(PagerPhysics.neighbor(of: 0, by: -1, count: 3) == 2)
        #expect(PagerPhysics.neighbor(of: 1, by: 1, count: 3) == 2)
        #expect(PagerPhysics.neighbor(of: 0, by: 1, count: 1) == nil)
    }
}

/// Recorded shapes of real trackpad swipes, played through the pages' gesture.
@Suite("Account page swipes")
struct PagerGestureTests {
    static let width: CGFloat = 320

    /// A swipe: touch, `moves` events of `dx`/`dy` at 120 Hz, then lifted, from `time`.
    static func swipe(dx: CGFloat, dy: CGFloat = 0, moves: Int, from time: TimeInterval = 0, momentum: Int = 0) -> [PagerScroll] {
        var events = [PagerScroll(phase: .mayBegin, time: time)]
        for index in 0..<moves {
            events.append(PagerScroll(phase: index == 0 ? .began : .changed, dx: dx, dy: dy, time: time + Double(index + 1) / 120))
        }
        let lift = time + Double(moves + 1) / 120
        events.append(PagerScroll(phase: .ended, time: lift))
        for index in 0..<momentum {
            events.append(PagerScroll(phase: .none, momentum: index == 0 ? .began : .changed, dx: dx * 0.9, time: lift + Double(index + 1) / 120))
        }
        if momentum > 0 { events.append(PagerScroll(phase: .none, momentum: .ended, time: lift + Double(momentum + 1) / 120)) }
        return events
    }

    /// Plays the events, then lets the landing run; returns each event's decision.
    @discardableResult
    static func play(_ events: [PagerScroll], on gesture: inout PagerGesture) -> [PagerGesture.Decision] {
        let decisions = events.map { gesture.handle($0) }
        var time = (events.last?.time ?? 0)
        while gesture.advance(to: time) { time += 1.0 / 120 }
        return decisions
    }

    @Test("A slow drag past halfway lands on the next page; short of halfway it springs back")
    func slowDrags() {
        var gesture = PagerGesture(count: 3, width: Self.width)
        Self.play(Self.swipe(dx: -2, moves: 90), on: &gesture)
        #expect(gesture.target == 1 && gesture.position == 1)
        Self.play(Self.swipe(dx: -2, moves: 60, from: 5), on: &gesture)
        #expect(gesture.target == 1 && gesture.position == 1)
    }

    @Test("A short fast flick glides to the next page, its momentum swallowed")
    func flick() {
        var gesture = PagerGesture(count: 3, width: Self.width)
        let decisions = Self.play(Self.swipe(dx: -12, moves: 5, momentum: 20), on: &gesture)
        #expect(gesture.target == 1 && gesture.position == 1)
        #expect(decisions.dropFirst(2).allSatisfy { $0 == .consume || $0 == .hold })
    }

    @Test("The landing starts at the swipe's own speed: no jump or stop at the lift")
    func continuity() {
        var gesture = PagerGesture(count: 3, width: Self.width)
        let events = Self.swipe(dx: -6, moves: 12)
        for event in events { _ = gesture.handle(event) }
        let lift = events.last!.time
        let atLift = gesture.position
        gesture.advance(to: lift + 0.0005)
        let speed = (gesture.position - atLift) / 0.0005
        // 6 points every 1/120 s across 320 points is 2.25 pages a second.
        #expect(abs(speed - 2.25) < 0.25)
    }

    @Test("Past the last page it gives with resistance and comes back to the last page")
    func rubberBand() {
        var gesture = PagerGesture(count: 2, width: Self.width, page: 1)
        let events = Self.swipe(dx: -10, moves: 30)
        for event in events.dropLast() { _ = gesture.handle(event) }
        #expect(gesture.position > 1 && gesture.position < 1 + 300 / Self.width)
        Self.play([events.last!], on: &gesture)
        #expect(gesture.target == 1 && gesture.position == 1)
    }

    @Test("Ending without momentum, cancelled, or gone quiet all land on a page")
    func everyEnding() {
        var cancelled = PagerGesture(count: 3, width: Self.width)
        var events = Self.swipe(dx: -8, moves: 25)
        events[events.count - 1].phase = .cancelled
        Self.play(events, on: &cancelled)
        #expect(cancelled.position == CGFloat(cancelled.target))

        var quiet = PagerGesture(count: 3, width: Self.width)
        let moving = Self.swipe(dx: -8, moves: 25).dropLast()
        for event in moving { _ = quiet.handle(event) }
        let early = quiet.finishIfStalled(at: moving.last!.time + 0.3)
        let late = quiet.finishIfStalled(at: moving.last!.time + 0.6)
        #expect(early == .none && late == .landed)
        var time = moving.last!.time + 0.6
        while quiet.advance(to: time) { time += 1.0 / 120 }
        #expect(quiet.position == 1)

        var lostFocus = PagerGesture(count: 3, width: Self.width)
        for event in moving { _ = lostFocus.handle(event) }
        lostFocus.cancel(at: moving.last!.time)
        var later = moving.last!.time
        while lostFocus.advance(to: later) { later += 1.0 / 120 }
        #expect(lostFocus.position == 1 && !lostFocus.isMoving)
    }

    @Test("A swipe that pauses lands, and moving again picks the pages up where they are, never the list")
    func pauseMidSwipe() {
        var gesture = PagerGesture(count: 3, width: Self.width)
        let first = Self.swipe(dx: -8, moves: 10).dropLast()
        for event in first { _ = gesture.handle(event) }
        let pause = first.last!.time + PagerGesture.stall
        #expect(gesture.finishIfStalled(at: pause) == .landed)
        #expect(!gesture.isTracking && gesture.isSettling)
        gesture.advance(to: pause + 0.05)
        let landing = gesture.position
        #expect(gesture.finishIfStalled(at: pause + 1) == .none)

        var decisions: [PagerGesture.Decision] = []
        decisions.append(gesture.handle(PagerScroll(phase: .changed, dx: -8, time: pause + 0.05)))
        #expect(gesture.isTracking && !gesture.isSettling)
        #expect(abs(gesture.position - (landing + 8 / Self.width)) < 0.001)
        for index in 1..<60 {
            decisions.append(gesture.handle(PagerScroll(phase: .changed, dx: -8, time: pause + 0.05 + Double(index) / 120)))
        }
        decisions += Self.play([PagerScroll(phase: .ended, time: pause + 0.6)], on: &gesture)
        #expect(decisions.allSatisfy { $0 == .consume })
        #expect(gesture.target == 1 && gesture.position == 1, "still one swipe: one page at most")
    }

    @Test("A swipe too short to say which way that goes quiet hands its held events to the list")
    func undecidedSilence() {
        var gesture = PagerGesture(count: 3, width: Self.width)
        let touch = [
            PagerScroll(phase: .mayBegin, time: 0),
            PagerScroll(phase: .began, dx: -1, time: 0.01),
            PagerScroll(phase: .changed, dx: -1, time: 0.02),
        ]
        #expect(touch.map { gesture.handle($0) } == [.pass, .hold, .hold])
        #expect(gesture.finishIfStalled(at: 0.3) == .none)
        #expect(gesture.finishIfStalled(at: 0.6) == .flush)
        #expect(gesture.handle(PagerScroll(phase: .changed, dx: -20, time: 0.7)) == .pass)
        #expect(gesture.position == 0 && !gesture.isMoving)
    }

    @Test("Fingers resting mid-landing hold it; lifting without a swipe lets it finish")
    func restingFingers() {
        var gesture = PagerGesture(count: 3, width: Self.width)
        gesture.select(2, at: 0)
        gesture.advance(to: 0.05)
        _ = gesture.handle(PagerScroll(phase: .mayBegin, time: 0.05))
        let held = gesture.position
        #expect(!gesture.isSettling && held > 0 && held < 2)
        Self.play([PagerScroll(phase: .cancelled, time: 0.3)], on: &gesture)
        #expect(gesture.position == 2)
    }

    @Test("A new swipe during the landing carries on from where the pages are")
    func swipeDuringLanding() {
        var gesture = PagerGesture(count: 3, width: Self.width)
        let first = Self.swipe(dx: -12, moves: 5, momentum: 3)
        for event in first.prefix(8) { _ = gesture.handle(event) }
        let lift = first[7].time
        gesture.advance(to: lift + 0.05)
        let midway = gesture.position
        #expect(midway > 0 && midway < 1)
        let second = Self.swipe(dx: -12, moves: 5, from: lift + 0.05)
        _ = gesture.handle(second[0])
        _ = gesture.handle(second[1])
        #expect(abs(gesture.position - (midway + 12 / Self.width)) < 0.001)
        Self.play(Array(second.dropFirst(2)), on: &gesture)
        #expect(gesture.target == 2 && gesture.position == 2)
    }

    @Test("A mostly vertical swipe belongs to the list, its first events handed back", arguments: [
        (dx: CGFloat(1), dy: CGFloat(-3)), (dx: 2, dy: 2), (dx: 0, dy: -5),
    ])
    func vertical(dx: CGFloat, dy: CGFloat) {
        var gesture = PagerGesture(count: 3, width: Self.width)
        let decisions = Self.play(Self.swipe(dx: dx, dy: dy, moves: 10), on: &gesture)
        #expect(!decisions.contains(.consume))
        #expect(decisions.contains(.replay))
        #expect(gesture.position == 0)
    }

    @Test("A diagonal swipe that's more across than up turns the page")
    func diagonal() {
        var gesture = PagerGesture(count: 3, width: Self.width)
        Self.play(Self.swipe(dx: -6, dy: 4, moves: 40), on: &gesture)
        #expect(gesture.target == 1)
    }

    @Test("A swipe starting outside the pages is never theirs")
    func outside() {
        var gesture = PagerGesture(count: 3, width: Self.width)
        var events = Self.swipe(dx: -10, moves: 20)
        for index in events.indices { events[index].isInside = false }
        #expect(Self.play(events, on: &gesture).allSatisfy { $0 == .pass })
    }
}

@Suite("Account tab widths")
struct TabWidthTests {
    @Test("When the names fit, each tab gets what it needs and the room left is shared")
    func fits() {
        let widths = TabWidths.fit([60, 100, 80], into: 300, minimum: 40)
        #expect(widths == [80, 120, 100])
    }

    @Test("When they don't, the longest give way first and short names stay whole")
    func squeezes() {
        let widths = TabWidths.fit([60, 200, 180], into: 300, minimum: 40)
        #expect(widths[0] == 60)
        #expect(widths[1] == 120 && widths[2] == 120)
        #expect(widths.reduce(0, +) == 300)
    }

    @Test("The pill's edges follow the tabs' own widths")
    func offsets() {
        let widths: [CGFloat] = [50, 100, 70]
        #expect(TabWidths.offset(0, widths: widths) == 0)
        #expect(TabWidths.offset(1.5, widths: widths) == 100)
        #expect(TabWidths.offset(3, widths: widths) == 220)
    }
}
