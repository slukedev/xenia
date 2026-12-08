//! Motion tokens per dialect (`DESIGN.md`, "Motion tokens"). Durations read Reduce Motion, so a
//! transition bound to [`transition_ms`] jumps when the user asked for less motion.

use nsh_core::prelude::*;

use super::{Platform, platform};

/// A duration token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionDuration {
    /// Hover, color.
    Instant,
    /// Press, control state.
    Fast,
    /// Selection slide, glyph swap, leaving.
    Base,
    /// Menus, dialogs, sheets opening.
    Slow,
    /// Lists arriving, pages.
    Slower,
}

/// An easing token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ease {
    /// Something arrives: fast start, long settle.
    Enter,
    /// Something moves from one place to another.
    Move,
    /// Something leaves: accelerates away.
    Exit,
}

/// The motion set of a dialect, with Reduce Motion applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionTokens {
    pub platform: Platform,
    /// The user asked for less motion: durations are zero, movement becomes fades.
    pub reduced: bool,
}

/// The motion tokens drawn now (reading it subscribes to the dialect and Reduce Motion).
pub fn motion_tokens() -> MotionTokens {
    MotionTokens { platform: platform(), reduced: reduce_motion() }
}

/// A binding of `duration` in milliseconds for `.duration(..)`: zero under Reduce Motion.
pub fn transition_ms(duration: MotionDuration) -> impl Fn() -> f32 + Clone + 'static {
    move || motion_tokens().ms(duration)
}

impl MotionTokens {
    /// `duration` in milliseconds as the dialect has it, ignoring Reduce Motion.
    pub fn nominal_ms(&self, duration: MotionDuration) -> f32 {
        use MotionDuration::*;
        let table: [f32; 5] = match self.platform {
            Platform::Ios | Platform::MacOs => [120.0, 180.0, 250.0, 350.0, 500.0],
            Platform::Android => [100.0, 200.0, 300.0, 450.0, 600.0],
            Platform::Windows => [83.0, 167.0, 250.0, 333.0, 500.0],
            Platform::Gnome => [100.0, 150.0, 250.0, 300.0, 450.0],
        };
        table[match duration {
            Instant => 0,
            Fast => 1,
            Base => 2,
            Slow => 3,
            Slower => 4,
        }]
    }

    /// `duration` in milliseconds: zero under Reduce Motion.
    pub fn ms(&self, duration: MotionDuration) -> f32 {
        if self.reduced { 0.0 } else { self.nominal_ms(duration) }
    }

    /// A fade's duration: kept under Reduce Motion (a fade is the reduced form of movement),
    /// but short.
    pub fn fade_ms(&self, duration: MotionDuration) -> f32 {
        if self.reduced { self.nominal_ms(MotionDuration::Instant) } else { self.nominal_ms(duration) }
    }

    /// `ease` as a cubic Bézier `(x1, y1, x2, y2)`.
    pub fn bezier(&self, ease: Ease) -> (f32, f32, f32, f32) {
        match (self.platform, ease) {
            (Platform::Ios | Platform::MacOs, Ease::Enter) => (0.32, 0.72, 0.0, 1.0),
            (Platform::Ios | Platform::MacOs, Ease::Move) => (0.2, 0.8, 0.2, 1.0),
            (Platform::Ios | Platform::MacOs, Ease::Exit) => (0.4, 0.0, 1.0, 1.0),
            (Platform::Android, Ease::Enter) => (0.05, 0.7, 0.1, 1.0),
            (Platform::Android, Ease::Move) => (0.2, 0.0, 0.0, 1.0),
            (Platform::Android, Ease::Exit) => (0.3, 0.0, 0.8, 0.15),
            (Platform::Windows, Ease::Enter) => (0.0, 0.0, 0.0, 1.0),
            (Platform::Windows, Ease::Move) => (0.55, 0.55, 0.0, 1.0),
            (Platform::Windows, Ease::Exit) => (1.0, 0.0, 1.0, 1.0),
            (Platform::Gnome, Ease::Enter) => (0.33, 1.0, 0.68, 1.0),
            (Platform::Gnome, Ease::Move) => (0.65, 0.0, 0.35, 1.0),
            (Platform::Gnome, Ease::Exit) => (0.32, 0.0, 0.67, 0.0),
        }
    }

    /// `ease` as an [`Easing`] for animated values.
    pub fn easing(&self, ease: Ease) -> Easing {
        let (a, b, c, d) = self.bezier(ease);
        Easing::Bezier(a, b, c, d)
    }

    /// The spring for structure: sheets, swipes, things thrown. Windows has none (curves only),
    /// so its swipes settle on [`Ease::Move`].
    pub fn structure_spring(&self) -> Option<Spring> {
        let (stiffness, damping) = match self.platform {
            Platform::Ios | Platform::MacOs => (500.0, 45.0),
            Platform::Android => (380.0, 34.0),
            Platform::Gnome => (600.0, 50.0),
            Platform::Windows => return None,
        };
        Some(Spring { stiffness, damping, ..Spring::default() })
    }

    /// The playful spring: a count that pops, a reaction landing.
    pub fn playful_spring(&self) -> Option<Spring> {
        let (stiffness, damping) = match self.platform {
            Platform::Ios | Platform::MacOs => (300.0, 18.0),
            Platform::Android => (700.0, 24.0),
            Platform::Gnome => (400.0, 22.0),
            Platform::Windows => return None,
        };
        Some(Spring { stiffness, damping, ..Spring::default() })
    }

    /// How far a pressed control shrinks (`icon`: a small icon button shrinks more). GNOME
    /// presses with a wash only.
    pub fn press_scale(&self, icon: bool) -> f32 {
        if self.reduced {
            return 1.0;
        }
        match (self.platform, icon) {
            (Platform::Gnome, _) => 1.0,
            (Platform::Ios | Platform::MacOs, false) => 0.97,
            (Platform::Ios | Platform::MacOs, true) => 0.95,
            (_, false) => 0.98,
            (_, true) => 0.96,
        }
    }

    /// The scale something enters from.
    pub fn enter_scale(&self) -> f32 {
        if self.reduced {
            return 1.0;
        }
        match self.platform {
            Platform::Android => 0.92,
            Platform::Windows => 0.95,
            _ => 0.96,
        }
    }

    /// A travel distance in points: 0 small, 1 medium, 2 large, 3 page. Zero under Reduce Motion.
    pub fn distance(&self, step: usize) -> f32 {
        if self.reduced {
            return 0.0;
        }
        [4.0, 8.0, 16.0, 24.0][step.min(3)]
    }
}

/// A motion that brings something in: a fade, rising `rise` points and growing from the
/// dialect's enter scale when `grow`, over `duration` on the enter easing. NSH lands motions at
/// their end under Reduce Motion.
pub fn enter_motion(duration: MotionDuration, rise: f32, grow: bool) -> MotionSpec {
    let m = motion_untracked();
    let ms = m.nominal_ms(duration);
    let mut spec = MotionSpec::new(KeyframeTiming::new(ms).easing(m.easing(Ease::Enter)))
        .values(MotionChannel::Opacity, [0.0, 1.0]);
    if rise != 0.0 {
        spec = spec.values(MotionChannel::TranslateY, [rise, 0.0]);
    }
    if grow {
        spec = spec.values(MotionChannel::Scale, [m.enter_scale(), 1.0]);
    }
    spec
}

/// Transitions bound to the motion tokens.
pub trait Moves: Styled + Sized {
    /// Colors animate over `duration` with `ease` (hover washes, selection fills).
    fn moves_colors(self, duration: MotionDuration, ease: Ease) -> Self {
        let (a, b, c, d) = motion_untracked().bezier(ease);
        self.transition_colors().duration(transition_ms(duration)).ease_bezier(a, b, c, d)
    }

    /// Colors, opacity and transforms animate over `duration` with `ease` (press scale).
    fn moves_all(self, duration: MotionDuration, ease: Ease) -> Self {
        let (a, b, c, d) = motion_untracked().bezier(ease);
        self.transition().duration(transition_ms(duration)).ease_bezier(a, b, c, d)
    }
}

impl<T: Styled + Sized> Moves for T {}

/// The motion set without subscribing: for choices made once while building.
fn motion_untracked() -> MotionTokens {
    untracked(motion_tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_motion_zeroes_durations_and_distances() {
        for platform in Platform::ALL {
            let m = MotionTokens { platform, reduced: true };
            assert_eq!(m.ms(MotionDuration::Slow), 0.0);
            assert_eq!(m.distance(2), 0.0);
            assert_eq!(m.press_scale(false), 1.0);
            assert!(m.fade_ms(MotionDuration::Slow) > 0.0);
        }
    }

    #[test]
    fn durations_grow_and_leaving_is_faster_than_entering() {
        for platform in Platform::ALL {
            let m = MotionTokens { platform, reduced: false };
            let all = [
                MotionDuration::Instant,
                MotionDuration::Fast,
                MotionDuration::Base,
                MotionDuration::Slow,
                MotionDuration::Slower,
            ]
            .map(|d| m.ms(d));
            assert!(all.windows(2).all(|w| w[0] < w[1]), "{platform:?}");
            assert!(m.ms(MotionDuration::Base) < m.ms(MotionDuration::Slow));
        }
    }
}
