import AppKit

/// What the timeline's springs move: the rows on screen, by their layers.
@MainActor
protocol TimelineSpringsHost: AnyObject {
    /// Each row in `rect` (document coordinates), and its middle.
    func forEachRow(in rect: CGRect, _ body: (String, CGFloat) -> Void)
    /// Draws a row `lag` points behind where it sits (down is +), without laying it out.
    func moveRow(_ id: String, by lag: CGFloat)
}

/// On the Mac the pointer stands in for the finger: while the trackpad scrolls, rows near the
/// pointer move with it and rows farther away trail a little and spring back. Mouse wheels,
/// keys, the scroller and code move rows together.
@MainActor
final class TimelineSprings: NSObject {
    weak var host: (any TimelineSpringsHost)?
    /// The view whose display drives the springs, so they tick at its refresh rate.
    weak var view: NSView?

    private var states: [String: RowSpring] = [:]
    private var link: CADisplayLink?
    private var lastTick: CFTimeInterval = 0

    // Subtler and stiffer than iPhone's: a trackpad carries the page with more precision than a
    // thumb, rows are denser, and the window is taller.
    /// How far a row can trail behind.
    private static let maxOffset: CGFloat = 16
    /// Rows this far from the pointer trail by the whole scroll; nearer rows, proportionally less.
    private static let reach: CGFloat = 1300
    private static let stiffness: CGFloat = 300
    private static let damping: CGFloat = 30
    /// A step bigger than this is a jump, not a glide.
    private static let maxStep: CGFloat = 240

    /// The trackpad moved the document by `delta` (down the conversation is +), with the pointer
    /// at `pointerY` in document coordinates; `visible` is the rect now on screen.
    func scrolled(by delta: CGFloat, pointerY: CGFloat, visible: CGRect) {
        guard let host, delta != 0, abs(delta) < Self.maxStep else { return }
        host.forEachRow(in: visible) { id, midY in
            let resistance = min(abs(pointerY - midY) / Self.reach, 1)
            let offset = states[id, default: RowSpring()].offset + delta * resistance
            states[id, default: RowSpring()].offset = max(-Self.maxOffset, min(Self.maxOffset, offset))
        }
        applyOffsets()
        start()
    }

    /// A row left the screen or was reused for another.
    func forget(_ id: String) {
        guard states.removeValue(forKey: id) != nil else { return }
        host?.moveRow(id, by: 0)
    }

    /// Every row back in place at once: jumps, resizes, Reduce Motion.
    func reset() {
        guard !states.isEmpty || link != nil else { return }
        for id in states.keys { host?.moveRow(id, by: 0) }
        states.removeAll()
        stop()
    }

    private func start() {
        guard link == nil, let view else { return }
        let link = view.displayLink(target: self, selector: #selector(tick(_:)))
        let fastest = Float(view.window?.screen?.maximumFramesPerSecond ?? 120)
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: fastest, preferred: fastest)
        link.add(to: .main, forMode: .common)
        self.link = link
        lastTick = 0
    }

    private func stop() {
        link?.invalidate()
        link = nil
    }

    @objc private func tick(_ link: CADisplayLink) {
        guard host != nil else { return stop() }
        let dt = lastTick == 0 ? link.targetTimestamp - link.timestamp : min(link.timestamp - lastTick, 1.0 / 30)
        lastTick = link.timestamp
        // In place, by index: iterating a copy would copy the whole table on every frame.
        var moving = false
        var index = states.startIndex
        while index != states.endIndex {
            if !states.values[index].advance(by: CGFloat(dt), stiffness: Self.stiffness, damping: Self.damping) { moving = true }
            states.formIndex(after: &index)
        }
        applyOffsets()
        if !moving {
            states.removeAll(keepingCapacity: true)
            stop()
        }
    }

    private func applyOffsets() {
        guard let host else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for (id, state) in states { host.moveRow(id, by: state.offset) }
        CATransaction.commit()
    }
}
