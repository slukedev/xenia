import CoreGraphics
import Foundation

/// The arithmetic behind the Mac's account pages: how a swipe tracks, where it lands and how it
/// settles. Positions are in pages (1.5 is halfway from the second page to the third) and
/// velocities in pages per second, so nothing here depends on the column's width.
nonisolated enum PagerPhysics {
    /// Slower than this at release (points per second), a swipe settles on the nearest page;
    /// faster, it goes on to the next one in its direction, however little it moved.
    static let flickSpeed: CGFloat = 300

    /// Past the first or last page the pages follow less and less, never as far as a whole page,
    /// as a scroll view's edge gives.
    static func rubberBand(_ position: CGFloat, count: Int) -> CGFloat {
        let last = CGFloat(max(count - 1, 0))
        if position < 0 { return -resistance(-position) }
        if position > last { return last + resistance(position - last) }
        return position
    }

    private static func resistance(_ overshoot: CGFloat) -> CGFloat {
        (1 - 1 / (overshoot * 0.55 + 1))
    }

    /// The page a released swipe settles on: a slow one the nearest page, a flick where its
    /// speed would carry it, at least the next page its way. One step at most from the page it
    /// started on. `width` turns the flick speed into pages.
    static func target(position: CGFloat, velocity: CGFloat, from start: Int, count: Int, width: CGFloat = 320) -> Int {
        guard count > 0 else { return 0 }
        let flick = flickSpeed / max(width, 1)
        let projected = Int((position + velocity * projection).rounded())
        let page: Int
        if velocity > flick {
            page = max(projected, Int(position.rounded(.down)) + 1)
        } else if velocity < -flick {
            page = min(projected, Int(position.rounded(.up)) - 1)
        } else {
            page = Int(position.rounded())
        }
        return min(max(page, max(start - 1, 0)), min(start + 1, count - 1))
    }

    /// How far ahead a flick's speed is projected, in seconds of gliding.
    static let projection: CGFloat = 0.25

    /// A critically damped spring after `time` seconds, solved exactly so it moves the same at 60
    /// and 120 Hz. It starts with the swipe's own velocity, so a flick carries into the landing.
    static func spring(
        position: CGFloat, velocity: CGFloat, target: CGFloat, time: TimeInterval, response: TimeInterval = 0.35
    ) -> (position: CGFloat, velocity: CGFloat) {
        let omega = 2 * .pi / CGFloat(response)
        let t = CGFloat(time)
        let offset = position - target
        let decay = exp(-omega * t)
        let b = velocity + omega * offset
        return (target + (offset + b * t) * decay, (velocity - omega * b * t) * decay)
    }

    /// Close enough to rest that nothing on screen would move a pixel more.
    static func isSettled(position: CGFloat, velocity: CGFloat, target: CGFloat) -> Bool {
        abs(position - target) < 0.0005 && abs(velocity) < 0.01
    }

    /// Next and previous account, wrapping around the ends as Safari's tabs do.
    static func neighbor(of page: Int, by offset: Int, count: Int) -> Int? {
        guard count > 1 else { return nil }
        return ((page + offset) % count + count) % count
    }
}

/// How fast a swipe was moving as it ended, from the last few events rather than the last one,
/// which is often a pause or a lift.
nonisolated struct PagerVelocity {
    private var samples: [(time: TimeInterval, position: CGFloat)] = []
    private static let window: TimeInterval = 0.08

    mutating func reset() { samples.removeAll(keepingCapacity: true) }

    mutating func add(_ position: CGFloat, at time: TimeInterval) {
        samples.append((time, position))
        samples.removeAll { $0.time < time - Self.window }
    }

    /// Pages per second.
    var velocity: CGFloat {
        guard let first = samples.first, let last = samples.last, last.time - first.time > 0.004 else { return 0 }
        return (last.position - first.position) / CGFloat(last.time - first.time)
    }
}

/// How wide each account tab is: what its label needs when they all fit, with the room left
/// shared out; when they don't, the longest give way first, so a short name is never cut to
/// spare a long one.
nonisolated enum TabWidths {
    static func fit(_ ideal: [CGFloat], into width: CGFloat, minimum: CGFloat) -> [CGFloat] {
        guard !ideal.isEmpty else { return [] }
        let floors = ideal.map { max($0, minimum) }
        let total = floors.reduce(0, +)
        if total <= width {
            let extra = (width - total) / CGFloat(floors.count)
            return floors.map { $0 + extra }
        }
        guard minimum * CGFloat(floors.count) < width else { return floors.map { _ in minimum } }
        // The widest a tab may be so that they all fit, found by levelling the longest down.
        let sorted = floors.sorted()
        var remaining = width
        var cap = minimum
        for (index, value) in sorted.enumerated() {
            let left = CGFloat(sorted.count - index)
            if value * left >= remaining {
                cap = remaining / left
                break
            }
            remaining -= value
        }
        return floors.map { min($0, cap) }
    }

    /// Where along the bar a position in tabs falls: 1.5 is halfway across the second tab.
    static func offset(_ position: CGFloat, widths: [CGFloat]) -> CGFloat {
        guard !widths.isEmpty else { return 0 }
        let clamped = min(max(position, 0), CGFloat(widths.count))
        let index = min(Int(clamped.rounded(.down)), widths.count - 1)
        let before = widths.prefix(index).reduce(0, +)
        return before + (clamped - CGFloat(index)) * widths[index]
    }
}
