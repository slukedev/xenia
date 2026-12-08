//! The on / off switch in each dialect's proportions.

use nsh_core::prelude::*;

use crate::theme::{Ease, MotionDuration, Moves, Platform, Role, color, metrics, platform, tone};

use super::{StyleIf, focus_ring, target_slop};

/// A switch named `label` for screen readers; the row around it shows the visible title. `on_change` reports the next value; the owner
/// writes it back.
pub fn switch(
    checked: impl Fn() -> bool + Clone + 'static,
    label: impl Into<SharedString>,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    let p = untracked(platform);
    let (w, h, inset) = untracked(metrics).switch;
    let material = p == Platform::Android;
    let windows = p == Platform::Windows;
    // Material's thumb grows from 16 to 24 when on; Fluent's from 12 to 14.
    let (thumb_off, thumb_on) = match p {
        Platform::Android => (16.0, 24.0),
        Platform::Windows => (12.0, 14.0),
        _ => (h - inset * 2.0, h - inset * 2.0),
    };
    let travel = w - thumb_on - inset * 2.0;
    let on_fill = move || match platform() {
        Platform::Ios => color(Role::Success),
        _ => color(Role::Primary),
    };
    let label: SharedString = label.into();
    nsh_base::switch()
        .checked(checked)
        .accessibility_label(label)
        .hit_slop(target_slop(h))
        .on_change(move |next: &bool| {
            if untracked(platform).is_mobile() {
                haptic(Haptic::Selection);
            }
            on_change(*next);
        })
        .flex_row()
        .items_center()
        .gap_3()
        .focus_visible(focus_ring)
        .disabled_style(|s| s.opacity(0.4))
        .track_style(move |s| {
            s.w(px(w))
                .h(px(h))
                .rounded_full()
                .justify_center()
                .px(px(inset))
                .bg(if material || windows { tone(Role::Muted) } else { tone(Role::Secondary) })
                .style_if(material || windows, |s| s.border_2().border_color(tone(Role::Input)))
                .moves_colors(MotionDuration::Base, Ease::Move)
                .checked(|s| s.bg(on_fill).border_color(on_fill))
        })
        .thumb_style(move |s| {
            s.size(px(thumb_off))
                .rounded_full()
                .bg(if material || windows { tone(Role::Input) } else { tone(Role::PrimaryForeground) })
                .style_if(!material && !windows, |s| s.shadow_sm())
                .style_if(material || windows, |s| s.ml(px((thumb_on - thumb_off) / 2.0)))
                .moves_all(MotionDuration::Base, Ease::Move)
                .checked(move |s| {
                    s.translate_x(px(travel)).size(px(thumb_on)).ml(px(0.0)).bg(tone(Role::PrimaryForeground))
                })
        })
}
