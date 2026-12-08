//! The account badge on an avatar, as Messages and Mail mark a picture: a third of the avatar,
//! centered on the circle's edge at its bottom end (45 degrees), cut out of the picture by a
//! 2-point ring in the surface the avatar sits on, so it never reaches the initials.

use std::f32::consts::FRAC_1_SQRT_2;

use nsh_core::prelude::*;

use super::{AccountBadge, Avatar, AvatarSize, icon_points};
use crate::theme::{Role, person_color, tone};

/// Where a badge sits on an avatar of a side, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BadgeGeometry {
    /// The badge's side, without its ring.
    pub side: f32,
    /// The cut-out ring's width.
    pub ring: f32,
    /// From the avatar's bottom and end edges to the ringed badge's (negative: past them).
    pub inset: f32,
}

impl BadgeGeometry {
    pub(crate) fn of(avatar_side: f32) -> BadgeGeometry {
        let side = (avatar_side * 0.34).max(10.0);
        let ring = 2.0;
        let radius = avatar_side / 2.0;
        let center = radius + radius * FRAC_1_SQRT_2;
        let outer = side + ring * 2.0;
        BadgeGeometry { side, ring, inset: avatar_side - (center + outer / 2.0) }
    }

    /// The ringed badge's center and radius, from the avatar's center.
    #[cfg(test)]
    fn circle(self, avatar_side: f32) -> (f32, f32) {
        (avatar_side / 2.0 * FRAC_1_SQRT_2, self.side / 2.0 + self.ring)
    }
}

/// `badge` for an avatar of `avatar_side` points, ringed in `surface`: place it in the avatar's
/// box (relative).
pub(crate) fn badge_mark(badge: AccountBadge, avatar_side: f32, surface: Role) -> impl IntoElement {
    let g = BadgeGeometry::of(avatar_side);
    view()
        .absolute()
        .right(px(g.inset))
        .bottom(px(g.inset))
        .size(px(g.side + g.ring * 2.0))
        .rounded_full()
        .border(px(g.ring))
        .border_color(tone(surface))
        .bg(move || person_color(badge.color))
        .items_center()
        .justify_center()
        .text_color(tone(Role::PrimaryForeground))
        .accessibility_elements_hidden(true)
        .child(icon_points(badge.icon, (g.side * 0.6).round(), true))
}

/// `face`, built without `.badge`, at `size`, with `badge` at its bottom end, ringed in the
/// face's badge surface (`Avatar::badge_surface`, a list row's background by default).
pub fn badged_avatar(face: Avatar, size: AvatarSize, badge: Option<AccountBadge>) -> AnyElement {
    let Some(badge) = badge else { return face.size(size).into_element() };
    let side = size.points();
    let surface = face.surface();
    view()
        .relative()
        .size(px(side))
        .flex_shrink_0()
        .child(face.size(size))
        .child(badge_mark(badge, side, surface))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_is_a_third_of_the_avatar_on_its_edge() {
        for side in [36.0, 40.0, 42.0, 52.0, 56.0, 72.0] {
            let g = BadgeGeometry::of(side);
            assert!((g.side / side - 0.34).abs() < 0.001, "{side}");
            assert_eq!(g.ring, 2.0);
            // Its center is the circle's point at 45 degrees.
            let center = side - g.inset - (g.side / 2.0 + g.ring);
            let edge = side / 2.0 * (1.0 + FRAC_1_SQRT_2);
            assert!((center - edge).abs() < 0.01, "{side}: {center} {edge}");
        }
    }

    // Two initials at 40 % of the side are about 52 % wide and 29 % tall (cap height).
    #[test]
    fn the_badge_stays_off_the_initials() {
        for side in [36.0, 40.0, 42.0, 52.0, 56.0, 72.0] {
            let (center, radius) = BadgeGeometry::of(side).circle(side);
            let (half_w, half_h) = (side * 0.26, side * 0.145);
            let (dx, dy) = ((center - half_w).max(0.0), (center - half_h).max(0.0));
            let gap = (dx * dx + dy * dy).sqrt() - radius;
            assert!(gap > 0.0, "{side}: {gap}");
        }
    }
}
