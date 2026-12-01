import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The typing bubble's three breathing dots. Core Animation runs them in the render server, so
/// no frame of theirs reaches SwiftUI: drawn in SwiftUI, they kept the main thread a third busy
/// for as long as someone typed.
struct TypingDots: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    static let size: CGFloat = 7
    static let spacing: CGFloat = 4

    var body: some View {
        DotsLayerView(animates: !reduceMotion)
            .frame(width: Self.size * 3 + Self.spacing * 2, height: Self.size)
            .accessibilityHidden(true)
    }
}

#if os(macOS)
private struct DotsLayerView: NSViewRepresentable {
    let animates: Bool

    func makeNSView(context: Context) -> DotsView { DotsView() }

    func updateNSView(_ view: DotsView, context: Context) {
        view.animates = animates
    }
}
#else
private struct DotsLayerView: UIViewRepresentable {
    let animates: Bool

    func makeUIView(context: Context) -> DotsView { DotsView() }

    func updateUIView(_ view: DotsView, context: Context) {
        view.animates = animates
    }
}
#endif

private final class DotsView: PlatformView {
    private let dots = (0..<3).map { _ in CALayer() }

    var animates = true {
        didSet { if animates != oldValue { restart() } }
    }

    init() {
        super.init(frame: .zero)
        #if os(macOS)
        wantsLayer = true
        #else
        isUserInteractionEnabled = false
        registerForTraitChanges([UITraitUserInterfaceStyle.self, UITraitAccessibilityContrast.self]) { (view: DotsView, _) in
            view.applyColor()
        }
        #endif
        for dot in dots { hostLayer.addSublayer(dot) }
        applyColor()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private var hostLayer: CALayer {
        #if os(macOS)
        layer!
        #else
        layer
        #endif
    }

    #if os(macOS)
    override var isFlipped: Bool { true }

    override func layout() {
        super.layout()
        placeDots()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        restart()
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        applyColor()
    }
    #else
    override func layoutSubviews() {
        super.layoutSubviews()
        placeDots()
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        restart()
    }
    #endif

    private func placeDots() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for (index, dot) in dots.enumerated() {
            let x = CGFloat(index) * (TypingDots.size + TypingDots.spacing)
            dot.frame = CGRect(x: x, y: 0, width: TypingDots.size, height: TypingDots.size)
            dot.cornerRadius = TypingDots.size / 2
        }
        CATransaction.commit()
    }

    private func applyColor() {
        #if os(macOS)
        var color = NSColor.secondaryLabelColor.cgColor
        effectiveAppearance.performAsCurrentDrawingAppearance { color = NSColor.secondaryLabelColor.cgColor }
        #else
        let color = UIColor.secondaryLabel.resolvedColor(with: traitCollection).cgColor
        #endif
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        dots.forEach { $0.backgroundColor = color }
        CATransaction.commit()
    }

    /// One breath every second or so, each dot a beat behind the one before. Animations go when
    /// the view leaves its window, so they're added again whenever it comes back.
    private func restart() {
        for (index, dot) in dots.enumerated() {
            dot.removeAllAnimations()
            guard animates, window != nil else {
                dot.opacity = 0.6
                continue
            }
            dot.opacity = 0.35
            let fade = CABasicAnimation(keyPath: "opacity")
            fade.fromValue = 0.35
            fade.toValue = 0.9
            let grow = CABasicAnimation(keyPath: "transform.scale")
            grow.fromValue = 0.9
            grow.toValue = 1.02
            let breath = CAAnimationGroup()
            breath.animations = [fade, grow]
            breath.duration = 0.52
            breath.autoreverses = true
            breath.repeatCount = .infinity
            breath.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
            breath.beginTime = dot.convertTime(CACurrentMediaTime(), from: nil) + 0.15 * Double(index)
            breath.fillMode = .backwards
            dot.add(breath, forKey: "breath")
        }
    }
}
