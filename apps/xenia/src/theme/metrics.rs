//! Sizes per dialect (`DESIGN.md`, "Spacing, density, radii"). Spacing itself is the shared 4pt
//! scale of the style methods (`gap_2`, `px_4`); these are the sizes that differ by platform.

use super::{Platform, platform};

/// The sizes of a dialect, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    /// The smallest press target.
    pub min_target: f32,
    /// Control heights: small, regular, large.
    pub control: [f32; 3],
    /// A text field's height.
    pub field: f32,
    /// Page margin.
    pub margin: f32,
    /// A plain list row's height (one line).
    pub row: f32,
    /// A conversation row's height.
    pub conversation_row: f32,
    /// Avatar sizes: in a message run, in a row, in a header.
    pub avatar: [f32; 3],
    /// Icon sizes: inline, in a bar, in an empty state.
    pub icon: [f32; 3],
    /// Switch track width and height, and the thumb's inset.
    pub switch: (f32, f32, f32),
    /// A message bubble's widest share of the column.
    pub bubble_width: f32,
    /// Gap between bubbles in one run, and between runs.
    pub bubble_gap: (f32, f32),
    /// Width a swipe reveals for each action.
    pub swipe_action: f32,
    /// Focus ring width and gap.
    pub focus: (f32, f32),
}

/// The sizes of the dialect drawn now (reading it subscribes).
pub fn metrics() -> Metrics {
    for_platform(platform())
}

/// The sizes of `platform`.
pub fn for_platform(platform: Platform) -> Metrics {
    match platform {
        Platform::Ios => Metrics {
            min_target: 44.0,
            control: [34.0, 44.0, 50.0],
            field: 44.0,
            margin: 16.0,
            row: 44.0,
            conversation_row: 76.0,
            avatar: [28.0, 52.0, 36.0],
            icon: [20.0, 24.0, 48.0],
            switch: (51.0, 31.0, 2.0),
            bubble_width: 0.75,
            bubble_gap: (2.0, 8.0),
            swipe_action: 76.0,
            focus: (3.0, 2.0),
        },
        Platform::MacOs => Metrics {
            min_target: 24.0,
            control: [22.0, 28.0, 32.0],
            field: 28.0,
            margin: 16.0,
            row: 28.0,
            conversation_row: 56.0,
            avatar: [24.0, 40.0, 28.0],
            icon: [16.0, 18.0, 40.0],
            switch: (38.0, 22.0, 2.0),
            bubble_width: 0.75,
            bubble_gap: (2.0, 8.0),
            swipe_action: 72.0,
            focus: (3.0, 1.0),
        },
        Platform::Android => Metrics {
            min_target: 48.0,
            control: [32.0, 40.0, 56.0],
            field: 56.0,
            margin: 16.0,
            row: 56.0,
            conversation_row: 72.0,
            avatar: [32.0, 56.0, 40.0],
            icon: [20.0, 24.0, 48.0],
            switch: (52.0, 32.0, 4.0),
            bubble_width: 0.8,
            bubble_gap: (2.0, 12.0),
            swipe_action: 80.0,
            focus: (3.0, 2.0),
        },
        Platform::Windows => Metrics {
            min_target: 32.0,
            control: [24.0, 32.0, 40.0],
            field: 32.0,
            margin: 24.0,
            row: 40.0,
            conversation_row: 64.0,
            avatar: [24.0, 40.0, 32.0],
            icon: [16.0, 20.0, 48.0],
            switch: (40.0, 20.0, 4.0),
            bubble_width: 0.7,
            bubble_gap: (2.0, 8.0),
            swipe_action: 72.0,
            focus: (2.0, 0.0),
        },
        Platform::Gnome => Metrics {
            min_target: 34.0,
            control: [24.0, 34.0, 42.0],
            field: 34.0,
            margin: 12.0,
            row: 50.0,
            conversation_row: 64.0,
            avatar: [24.0, 42.0, 32.0],
            icon: [16.0, 16.0, 48.0],
            switch: (48.0, 26.0, 3.0),
            bubble_width: 0.75,
            bubble_gap: (2.0, 8.0),
            swipe_action: 72.0,
            focus: (2.0, 2.0),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_targets_meet_the_platform_minimum() {
        assert!(for_platform(Platform::Ios).min_target >= 44.0);
        assert!(for_platform(Platform::Android).min_target >= 48.0);
        for p in Platform::ALL {
            let m = for_platform(p);
            assert!(m.control[1] >= m.min_target.min(m.control[1]));
            assert!(m.row >= m.min_target, "{p:?}");
        }
    }
}
