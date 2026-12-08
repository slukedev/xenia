#if os(iOS)
import SwiftUI
import UIKit

extension View {
    /// The text field this modifies takes the keyboard as its sheet enters the window, so the
    /// keyboard rises with the sheet as in Messages. SwiftUI's own focus lands only once the
    /// sheet has settled.
    func keyboardRisesWithSheet() -> some View {
        background { FocusOnEntry().allowsHitTesting(false).accessibilityHidden(true) }
    }
}

private struct FocusOnEntry: UIViewRepresentable {
    func makeUIView(context: Context) -> Probe { Probe() }
    func updateUIView(_ uiView: Probe, context: Context) {}

    final class Probe: UIView {
        private var done = false

        override func didMoveToWindow() {
            super.didMoveToWindow()
            focusField()
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            focusField()
        }

        /// The field drawn over this background, found by sharing its frame. Once only: after
        /// that the field's focus is SwiftUI's.
        private func focusField() {
            guard !done, let window, !bounds.isEmpty else { return }
            let frame = convert(bounds, to: window)
            var ancestor = superview
            for _ in 0..<6 {
                guard let current = ancestor else { break }
                if let field = Self.field(in: current, over: frame, window: window) {
                    done = true
                    field.becomeFirstResponder()
                    return
                }
                ancestor = current.superview
            }
        }

        private static func field(in view: UIView, over frame: CGRect, window: UIWindow) -> UITextField? {
            if let field = view as? UITextField, field.convert(field.bounds, to: window).intersects(frame) {
                return field
            }
            for subview in view.subviews {
                if let field = field(in: subview, over: frame, window: window) { return field }
            }
            return nil
        }
    }
}
#endif
