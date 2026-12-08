//! Segmented controls and tabs: one row of choices with one indicator that slides to the
//! selection.

use nsh_core::prelude::*;

use super::{StyleIf, target_slop};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, color, corner, metrics, platform, tone,
};

/// How a row of choices looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SegmentStyle {
    /// A segmented control: a track with a raised thumb (Apple, GNOME), a connected button
    /// group (Material), a selector (Fluent).
    #[default]
    Segmented,
    /// Page tabs: labels with an accent bar under the selected one.
    Tabs,
}

/// A row of choices. `options` are (value, label); `selected` is the chosen value; `on_select`
/// reports a press. The owner shows the panel.
pub fn segmented(
    style: SegmentStyle,
    label: impl Into<SharedString>,
    options: Vec<(SharedString, SharedString)>,
    selected: impl Fn() -> SharedString + Clone + 'static,
    on_select: impl Fn(SharedString) + Clone + 'static,
) -> impl IntoElement {
    let p = untracked(platform);
    let height = untracked(metrics).control[if p.is_mobile() { 0 } else { 1 }];
    let tabs = style == SegmentStyle::Tabs;
    let underline = tabs || p == Platform::Windows;
    let item = move |(value, title): (SharedString, SharedString)| {
        let chosen = selected.clone();
        let current = value.clone();
        let is_selected = move || chosen() == current;
        let pick = on_select.clone();
        let next = value.clone();
        let weight = if p == Platform::Android && !tabs { FontWeight::MEDIUM } else { FontWeight::SEMIBOLD };
        nsh_base::tab()
            .selected(is_selected.clone())
            .on_press(move |_: &()| {
                if untracked(platform).is_mobile() {
                    haptic(Haptic::Selection);
                }
                pick(next.clone());
            })
            .hit_slop(target_slop(height))
            .flex_1()
            .min_w(px(64.0))
            .h(px(height))
            .px_3()
            .items_center()
            .justify_center()
            .moves_colors(MotionDuration::Instant, Ease::Move)
            .hover(|s| s.opacity(0.8))
            .focus_visible(|s| s.outline(px(2.0)).outline_color(tone(Role::FocusOuter)).outline_offset(px(-2.0)))
            .child(text(title).typeset_weight(TextRole::Subhead, weight).number_of_lines(1).text_color(move || {
                if is_selected() {
                    match (tabs, platform()) {
                        (true, _) => color(Role::AccentText),
                        (false, Platform::Android) => color(Role::SecondaryForeground),
                        _ => color(Role::Foreground),
                    }
                } else {
                    color(Role::MutedForeground)
                }
            }))
    };
    let row = nsh_base::tabs()
        .accessibility_label(label.into())
        .flex_row()
        .items_center()
        .when(!tabs, |t| {
            t.p(px(2.0)).rounded(corner(RadiusRole::Control)).bg(tone(match p {
                Platform::Android | Platform::Windows => Role::Background,
                _ => Role::Secondary,
            }))
        })
        .when(!tabs && matches!(p, Platform::Android | Platform::Windows), |t| {
            t.border_1().border_color(tone(Role::Input))
        })
        .indicator_style(move |s| {
            let s = s.moves_all(MotionDuration::Base, Ease::Move);
            if underline {
                s.bottom_0().h(px(3.0)).mx_4().rounded_full().bg(tone(Role::Primary))
            } else {
                s.top(px(2.0))
                    .bottom(px(2.0))
                    .rounded(corner(RadiusRole::Control))
                    .bg(tone(match p {
                        Platform::Android => Role::Accent,
                        Platform::Gnome => Role::Pressed,
                        _ => Role::Background,
                    }))
                    .style_if(p.is_apple(), |s| s.shadow_sm())
            }
        });
    row.children(options.into_iter().map(item))
}
