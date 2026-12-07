//! An avatar with its account badge sized to read at list size: the badge is 42 % of the
//! avatar and its symbol 62 % of the badge, so a 40-point row avatar carries a 17-point mark
//! with a 10-point glyph, where the avatar's own badge draws a 7-point blot.

use nsh_core::prelude::*;

use super::{AccountBadge, Avatar, AvatarSize, icon_points};
use crate::theme::{Role, metrics, person_color, tone};

/// `face`, built without `.badge`, at `size`, with `badge` at its bottom end.
pub fn badged_avatar(face: Avatar, size: AvatarSize, badge: Option<AccountBadge>) -> AnyElement {
    let Some(badge) = badge else { return face.size(size).into_element() };
    let m = untracked(metrics);
    let avatar_side = match size {
        AvatarSize::Message => m.avatar[0],
        AvatarSize::Row => m.avatar[1],
        AvatarSize::Header => m.avatar[2],
        AvatarSize::Points(p) => p,
    };
    let side = (avatar_side * 0.42).max(15.0);
    let ring = (side * 0.1).max(1.5);
    view()
        .relative()
        .size(px(avatar_side))
        .flex_shrink_0()
        .child(face.size(size))
        .child(
            view()
                .absolute()
                .right(px(-ring * 1.5))
                .bottom(px(-ring * 1.5))
                .size(px(side + ring * 2.0))
                .rounded_full()
                .border(px(ring))
                .border_color(tone(Role::Background))
                .bg(move || person_color(badge.color))
                .items_center()
                .justify_center()
                .text_color(tone(Role::PrimaryForeground))
                .accessibility_elements_hidden(true)
                .child(icon_points(badge.icon, side * 0.62, true)),
        )
        .into_element()
}
