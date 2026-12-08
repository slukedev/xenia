//! Search refinements and results: a chip that is on or off (a filter, or a menu of choices), and
//! a result row that can be the selected one, as Mail's and Photos' search show them.

use std::rc::Rc;

use nsh_core::prelude::*;

use super::{Icon, focus_ring, icon_points, target_slop};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, color, corner, platform, tone,
};

fn chip_height() -> f32 {
    match untracked(platform) {
        Platform::Ios | Platform::Android => 32.0,
        Platform::MacOs => 24.0,
        Platform::Windows | Platform::Gnome => 28.0,
    }
}

/// A filter chip: filled with the accent and naming its choice while on. `on_press` toggles it;
/// without one it is a menu's trigger, with a chevron.
pub fn choice_chip(
    glyph: Icon,
    label: impl Fn() -> SharedString + Clone + 'static,
    on: impl Fn() -> bool + Clone + 'static,
    on_press: Option<Rc<dyn Fn()>>,
) -> impl IntoElement {
    let opens_menu = on_press.is_none();
    let h = chip_height();
    let (fill, ink, selected) = (on.clone(), on.clone(), on);
    let name = label.clone();
    nsh_base::button()
        .selected(selected)
        .accessibility_label(move || Some(name()))
        .on_press(move || {
            if let Some(press) = &on_press {
                if untracked(platform).is_mobile() {
                    haptic(Haptic::Selection);
                }
                press();
            }
        })
        .hit_slop(target_slop(h))
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .h(px(h))
        .px(px(if h >= 32.0 { 12.0 } else { 8.0 }))
        .rounded_full()
        .bg(move || if fill() { color(Role::Primary) } else { color(Role::Secondary) })
        .text_color(move || if ink() { color(Role::PrimaryForeground) } else { color(Role::SecondaryForeground) })
        .moves_colors(MotionDuration::Base, Ease::Move)
        .active(|s| s.opacity(0.75))
        .focus_visible(focus_ring)
        .child(icon_points(glyph, 13.0, false))
        .child(text(label).typeset(TextRole::Subhead).number_of_lines(1))
        .child(opens_menu.then(|| view().opacity(0.7).child(icon_points(Icon::ChevronDown, 9.0, true))))
}

/// A result row around content the caller draws: the selection fill while `selected`, the
/// dialect's hover and press washes.
pub fn result_row(
    label: impl Into<SharedString>,
    selected: impl Fn() -> bool + Clone + 'static,
    on_press: impl Fn() + 'static,
    content: impl IntoElement,
) -> impl IntoElement {
    let p = untracked(platform);
    nsh_base::button()
        .selected(selected)
        .accessibility_label(label.into())
        .on_press(on_press)
        .flex_row()
        .items_start()
        .px(px(if p.is_mobile() { 16.0 } else { 8.0 }))
        .py(px(if p.is_mobile() { 10.0 } else { 6.0 }))
        .when(!p.is_mobile(), |b| b.mx(px(6.0)).rounded(corner(RadiusRole::Row)))
        .moves_colors(MotionDuration::Instant, Ease::Move)
        .when(!p.is_mobile(), |b| b.hover(|s| s.bg(tone(Role::Hover))))
        .active(|s| s.bg(tone(Role::Pressed)))
        .selected_style(move |s| {
            let s = s.bg(tone(Role::Selection));
            if p == Platform::MacOs { s.text_color(tone(Role::SelectionForeground)) } else { s }
        })
        .focus_visible(focus_ring)
        .child(content)
}
