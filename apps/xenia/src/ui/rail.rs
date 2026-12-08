//! Material's navigation rail: each destination an icon in the 56x32 active-indicator pill with
//! its label under it, and the floating action button at the rail's top.

use std::rc::Rc;

use nsh_core::prelude::*;

use super::{Icon, ItemTint, count_badge, focus_ring, icon_points, target_slop};
use crate::theme::{Ease, MotionDuration, Moves, Role, TextRole, Typeset, color, person_color, tone};

/// What a destination shows in its pill: a glyph in its tint, or a face (an account's photo or
/// initials).
pub enum RailLead {
    Glyph(Icon, ItemTint),
    Face(Box<AnyElement>),
}

/// A destination of the rail. The pill fills and widens into place as it is chosen; the unread
/// count sits on the pill's corner.
pub fn rail_item(
    lead: RailLead,
    label: impl Into<SharedString>,
    count: impl Fn() -> u32 + Clone + 'static,
    selected: impl Fn() -> bool + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label: SharedString = label.into();
    let named = label.clone();
    let counted = count.clone();
    let lit = selected.clone();
    let ink = selected.clone();
    let lead = match lead {
        RailLead::Glyph(glyph, tint) => view()
            .text_color(move || match tint {
                ItemTint::Accent => color(Role::Foreground),
                ItemTint::Person(i) => person_color(i),
            })
            .child(icon_points(glyph, 24.0, false))
            .into_element(),
        RailLead::Face(face) => *face,
    };
    nsh_base::button()
        .selected(selected)
        .accessibility_label(move || {
            let n = counted();
            if n > 0 { SharedString::from(format!("{named}, {n} unread")) } else { named.clone() }
        })
        .hit_slop(target_slop(56.0))
        .on_press(on_press)
        .w_full()
        .items_center()
        .gap(px(4.0))
        .py(px(6.0))
        .focus_visible(focus_ring)
        .child(
            view()
                .relative()
                .w(px(56.0))
                .h(px(32.0))
                .items_center()
                .justify_center()
                .child(
                    view()
                        .absolute()
                        .top(px(0.0))
                        .left(px(0.0))
                        .w(px(56.0))
                        .h(px(32.0))
                        .rounded_full()
                        .bg(tone(Role::Selection))
                        .style_when(move || !lit(), |s| s.opacity(0.0).scale(0.6))
                        .moves_all(MotionDuration::Base, Ease::Move)
                        .accessibility_elements_hidden(true),
                )
                .child(lead)
                .child(view().absolute().top(px(-4.0)).right(px(2.0)).child(count_badge(count, false))),
        )
        .child(
            text(label)
                .typeset_weight(TextRole::Caption, FontWeight::MEDIUM)
                .text_color(move || if ink() { color(Role::Foreground) } else { color(Role::MutedForeground) })
                .number_of_lines(1)
                .text_center()
                .px_1()
                .moves_colors(MotionDuration::Base, Ease::Move),
        )
}

/// The rail's floating action button: the primary action's glyph on the tonal container, 56dp
/// with the FAB's 16dp corners.
pub fn rail_fab(glyph: Icon, label: impl Into<SharedString>, on_press: impl Fn() + 'static) -> impl IntoElement {
    let on_press = Rc::new(on_press);
    nsh_base::button()
        .accessibility_label(label.into())
        .on_press(move || on_press())
        .w(px(56.0))
        .h(px(56.0))
        .rounded(px(16.0))
        .items_center()
        .justify_center()
        .bg(tone(Role::Accent))
        .text_color(tone(Role::AccentForeground))
        .shadow_md()
        .moves_all(MotionDuration::Fast, Ease::Move)
        .active(|s| s.scale(0.96).opacity(0.9))
        .focus_visible(focus_ring)
        .child(icon_points(glyph, 24.0, false))
}
