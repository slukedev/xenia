import AppKit
import QuartzCore
import SwiftUI
import XeniaCore

/// Where the account pages are, for the tab bar's pill. Written by the pages' own view every
/// frame they move; only the pill reads `progress`.
@Observable
final class MacPagerState {
    /// Which page shows, fractionally: 1.5 is halfway from the second page to the third.
    var progress: CGFloat = 0
    /// The page nearest the middle, changing only as one passes another.
    var nearest = 0
}

/// The account pages side by side, moved in AppKit so a swipe never makes SwiftUI lay the window
/// out again. `PagerGesture` decides what each scroll event does; this view feeds it the
/// window's scroll events before the lists see them, moves the strip, and runs the landing on
/// the display's own refresh. Each page and the tab bar are their own hosting views, so moving
/// them redraws nothing inside.
final class AccountPagesView: NSView {
    /// Told the page a swipe or a tab chose, as soon as it's chosen.
    var commit: (AccountId) -> Void = { _ in }
    var reduceMotion = false

    private let state: MacPagerState
    private let makePage: (AccountId) -> AnyView
    private let strip = NSView()
    private let bar: NSHostingView<AnyView>
    /// AppKit's glass, so the pages' rows blur under it: SwiftUI's glass only samples its own
    /// hosting view.
    private let barGlass = NSGlassEffectView()
    private var ids: [AccountId] = []
    private var pages: [AccountId: NSHostingView<AnyView>] = [:]

    private var gesture = PagerGesture(count: 0, width: 0)
    /// The swipe's first events, kept until it's clear whether they're the list's.
    private var held: [NSEvent] = []
    private var monitor: Any?
    private var resignObserver: (any NSObjectProtocol)?
    private var link: CADisplayLink?
    private var stallCheck: Task<Void, Never>?
    /// A mouse wheel's sideways click turns one page; a burst of them, still one.
    private var lastWheelStep: TimeInterval = 0

    static let barHeight: CGFloat = 40
    static let barMargin: CGFloat = 10
    /// What the lists leave clear under their last row for the floating bar.
    static var barSpace: CGFloat { barHeight + barMargin * 2 }

    init(state: MacPagerState, bar: AnyView, makePage: @escaping (AccountId) -> AnyView) {
        self.state = state
        self.makePage = makePage
        self.bar = NSHostingView(rootView: bar)
        super.init(frame: .zero)
        wantsLayer = true
        layer?.masksToBounds = true
        strip.wantsLayer = true
        addSubview(strip)
        self.bar.sizingOptions = []
        barGlass.cornerRadius = Self.barHeight / 2
        barGlass.contentView = self.bar
        addSubview(barGlass)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    // MARK: Pages

    func update(ids newIDs: [AccountId], page: AccountId?) {
        if newIDs != ids {
            for (id, view) in pages where !newIDs.contains(id) {
                view.removeFromSuperview()
                pages[id] = nil
            }
            for id in newIDs where pages[id] == nil {
                let host = NSHostingView(rootView: makePage(id))
                host.sizingOptions = []
                strip.addSubview(host)
                pages[id] = host
            }
            ids = newIDs
            gesture.setCount(ids.count)
            needsLayout = true
        }
        let index = page.flatMap { ids.firstIndex(of: $0) } ?? 0
        if index != gesture.target || (!gesture.isMoving && gesture.position != CGFloat(index)) {
            gesture.jump(to: index)
            stopLink()
            place()
        }
    }

    /// A tab chosen: the pages slide there, or under Reduce Motion fade. From the keyboard they
    /// change at once.
    func select(_ index: Int, animated: Bool) {
        guard ids.indices.contains(index) else { return }
        commit(ids[index])
        if animated && !reduceMotion {
            gesture.select(index, at: CACurrentMediaTime())
            apply()
            return
        }
        if animated {
            let fade = CATransition()
            fade.type = .fade
            fade.duration = 0.2
            fade.timingFunction = CAMediaTimingFunction(name: .easeOut)
            layer?.add(fade, forKey: "page")
        }
        gesture.jump(to: index)
        apply()
    }

    override func layout() {
        super.layout()
        let size = bounds.size
        // Positions are in pages, so a resize keeps the page that shows aligned.
        gesture.width = size.width
        strip.frame.size = CGSize(width: size.width * CGFloat(max(ids.count, 1)), height: size.height)
        for (index, id) in ids.enumerated() {
            pages[id]?.frame = CGRect(x: CGFloat(index) * size.width, y: 0, width: size.width, height: size.height)
        }
        barGlass.frame = CGRect(
            x: Self.barMargin, y: Self.barMargin,
            width: max(0, size.width - Self.barMargin * 2), height: Self.barHeight
        )
        place()
    }

    /// Moves the strip to the gesture's position. Only pages in view are shown, so the others
    /// are out of the key view loop, VoiceOver and drawing, while keeping their place in their
    /// lists.
    private func place() {
        let position = gesture.position
        let width = bounds.width
        let scale = window?.backingScaleFactor ?? 2
        strip.setFrameOrigin(CGPoint(x: (-position * width * scale).rounded() / scale, y: 0))
        for (index, id) in ids.enumerated() {
            let shows = abs(CGFloat(index) - position) < 1
            if let page = pages[id], page.isHidden == shows { page.isHidden = !shows }
        }
        state.progress = position
        let nearest = gesture.nearest
        if state.nearest != nearest {
            state.nearest = nearest
            if gesture.isTracking {
                NSHapticFeedbackManager.defaultPerformer.perform(.alignment, performanceTime: .now)
            }
        }
    }

    // MARK: Events

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let monitor { NSEvent.removeMonitor(monitor) }
        if let resignObserver { NotificationCenter.default.removeObserver(resignObserver) }
        monitor = nil
        resignObserver = nil
        held.removeAll()
        guard let window else {
            gesture.jump(to: gesture.target)
            stopLink()
            return
        }
        monitor = NSEvent.addLocalMonitorForEvents(matching: .scrollWheel) { [weak self] event in
            self?.handle(event) ?? event
        }
        resignObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.didResignKeyNotification, object: window, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.land() }
        }
    }

    private func handle(_ event: NSEvent) -> NSEvent? {
        guard event.window === window, ids.count > 1, !isHiddenOrHasHiddenAncestor else { return event }
        guard event.hasPreciseScrollingDeltas else { return wheel(event) }
        let scroll = PagerScroll(event, inside: contains(event))
        // Held from a swipe that never said which way it went nor ended: the list's after all.
        if scroll.phase == .began { flushHeld() }
        let decision = feed(scroll)
        switch decision {
        case .pass:
            return event
        case .consume:
            held.removeAll()
            return nil
        case .hold:
            held.append(event)
            return nil
        case .replay:
            flushHeld()
            return event
        }
    }

    private func flushHeld() {
        let earlier = held
        held.removeAll()
        for event in earlier { window?.sendEvent(event) }
    }

    /// Hands one event to the gesture and shows what it did.
    @discardableResult
    func feed(_ scroll: PagerScroll) -> PagerGesture.Decision {
        let target = gesture.target
        let decision = gesture.handle(scroll)
        if gesture.target != target, ids.indices.contains(gesture.target) { commit(ids[gesture.target]) }
        apply()
        return decision
    }

    /// Shows the position, runs the landing if there is one, and watches a swipe the pages
    /// hold for going quiet.
    private func apply() {
        place()
        if gesture.isSettling { startLink() } else { stopLink() }
        stallCheck?.cancel()
        guard gesture.watchesForStall else { return }
        stallCheck = Task { [weak self] in
            try? await Task.sleep(for: .seconds(PagerGesture.stall + 0.02))
            guard !Task.isCancelled else { return }
            self?.finishIfStalled()
        }
    }

    private func finishIfStalled() {
        let target = gesture.target
        switch gesture.finishIfStalled(at: CACurrentMediaTime()) {
        case .none:
            return
        case .flush:
            flushHeld()
        case .landed:
            if gesture.target != target, ids.indices.contains(gesture.target) { commit(ids[gesture.target]) }
        }
        apply()
    }

    /// The window lost focus mid-swipe: land on a page now.
    private func land() {
        let target = gesture.target
        gesture.cancel(at: CACurrentMediaTime())
        if gesture.target != target, ids.indices.contains(gesture.target) { commit(ids[gesture.target]) }
        held.removeAll()
        apply()
    }

    /// A mouse's sideways wheel (or Shift with the wheel) steps a page, as Safari steps tabs.
    private func wheel(_ event: NSEvent) -> NSEvent? {
        let dx = event.scrollingDeltaX
        guard dx != 0, abs(dx) > abs(event.scrollingDeltaY), contains(event) else { return event }
        if event.timestamp - lastWheelStep > 0.3 {
            lastWheelStep = event.timestamp
            select(min(max(gesture.target + (dx < 0 ? 1 : -1), 0), ids.count - 1), animated: true)
        }
        return nil
    }

    private func contains(_ event: NSEvent) -> Bool {
        bounds.contains(convert(event.locationInWindow, from: nil))
    }

    // MARK: Landing

    private func startLink() {
        guard link == nil else { return }
        let link = displayLink(target: self, selector: #selector(step(_:)))
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    private func stopLink() {
        link?.invalidate()
        link = nil
    }

    @objc private func step(_ link: CADisplayLink) {
        if !gesture.advance(to: link.targetTimestamp) { stopLink() }
        place()
    }
}

private extension PagerScroll {
    init(_ event: NSEvent, inside: Bool) {
        self.init(
            phase: Phase(event.phase), momentum: Momentum(event.momentumPhase),
            dx: event.scrollingDeltaX, dy: event.scrollingDeltaY, time: event.timestamp, isInside: inside
        )
    }
}

private extension PagerScroll.Phase {
    init(_ phase: NSEvent.Phase) {
        if phase.contains(.mayBegin) {
            self = .mayBegin
        } else if phase.contains(.began) {
            self = .began
        } else if phase.contains(.ended) {
            self = .ended
        } else if phase.contains(.cancelled) {
            self = .cancelled
        } else if phase.isEmpty {
            self = .none
        } else {
            self = .changed
        }
    }
}

private extension PagerScroll.Momentum {
    init(_ phase: NSEvent.Phase) {
        if phase.isEmpty {
            self = .none
        } else if phase.contains(.began) {
            self = .began
        } else if phase.contains(.ended) || phase.contains(.cancelled) {
            self = .ended
        } else {
            self = .changed
        }
    }
}
