import CoreGraphics

/// A timeline row's lag behind the scroll, pulled back to rest by a damped spring.
struct RowSpring {
    var offset: CGFloat = 0
    var velocity: CGFloat = 0

    /// Advances by `dt` seconds of real time. Returns whether it came to rest.
    mutating func advance(by dt: CGFloat, stiffness: CGFloat, damping: CGFloat) -> Bool {
        velocity += (-stiffness * offset - damping * velocity) * dt
        offset += velocity * dt
        guard abs(offset) < 0.05 && abs(velocity) < 0.5 else { return false }
        offset = 0
        velocity = 0
        return true
    }
}
