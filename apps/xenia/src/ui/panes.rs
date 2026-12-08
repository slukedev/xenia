//! The switcher between a settings window's panes, in each desktop dialect's shape: macOS's
//! toolbar of glyphs over labels, GNOME's view switcher, Windows' navigation list. One selection
//! fill slides to the chosen pane; arrow keys move between panes.

use nsh_core::prelude::*;

use super::{Icon, IconSize, focus_ring, icon_when};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, color, corner, metrics, platform, tone,
};

/// One pane: its value, glyph and name.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneItem {
    pub value: SharedString,
    pub icon: Icon,
    pub label: SharedString,
}

/// The switcher. `vertical` lays the panes out as a list (Windows' navigation pane).
pub fn pane_switcher(
    label: impl Into<SharedString>,
    items: Vec<PaneItem>,
    selected: impl Fn() -> SharedString + Clone + 'static,
    on_select: impl Fn(SharedString) + Clone + 'static,
    compact: bool,
) -> impl IntoElement {
    let p = untracked(platform);
    let vertical = p == Platform::Windows;
    // Narrow windows: Windows' pane shows only its glyphs, GNOME's switcher becomes the bottom
    // bar's glyphs over labels (AdwViewSwitcherBar).
    let icon_only = vertical && compact;
    let bar = compact && p == Platform::Gnome;
    let stacked = p == Platform::MacOs || bar;
    let item = move |pane: PaneItem| {
        let chosen = selected.clone();
        let current = pane.value.clone();
        let is_selected = move || chosen() == current;
        let pick = on_select.clone();
        let next = pane.value.clone();
        let filled = is_selected.clone();
        let tint = is_selected.clone();
        nsh_base::tab()
            .selected(is_selected.clone())
            .on_press(move |_: &()| pick(next.clone()))
            .accessibility_label(pane.label.clone())
            .relative()
            .items_center()
            .when(vertical && !icon_only, |t| t.flex_row().gap_3().h(px(36.0)).px_3().w_full())
            .when(icon_only, |t| t.h(px(40.0)).w(px(40.0)).justify_center())
            .when(bar, |t| t.flex_1())
            .when(stacked, |t| t.gap(px(2.0)).min_w(px(64.0)).h(px(52.0)).px_2().justify_center())
            .when(!vertical && !stacked, |t| t.flex_row().gap_2().h(px(34.0)).px_3().justify_center())
            .rounded(corner(RadiusRole::Control))
            .moves_colors(MotionDuration::Base, Ease::Move)
            .hover(|s| s.bg(tone(Role::Hover)))
            .active(|s| s.bg(tone(Role::Pressed)))
            .selected_style(move |s| {
                s.bg(tone(match platform() {
                    Platform::Gnome => Role::Pressed,
                    _ => Role::Secondary,
                }))
            })
            .focus_visible(focus_ring)
            .child(vertical.then(|| {
                view()
                    .absolute()
                    .left(px(0.0))
                    .w(px(3.0))
                    .h(px(16.0))
                    .rounded_full()
                    .bg(tone(Role::Primary))
                    .style_when(move || !filled(), |s| s.opacity(0.0))
                    .moves_all(MotionDuration::Base, Ease::Move)
            }))
            .child(
                view()
                    .text_color(
                        move || if stacked && tint() { color(Role::AccentText) } else { color(Role::Foreground) },
                    )
                    .child(icon_when(pane.icon, if stacked { IconSize::Bar } else { IconSize::Inline }, {
                        let selected = is_selected.clone();
                        move || stacked && selected()
                    })),
            )
            .child((!icon_only).then(|| {
                text(pane.label)
                    .typeset(if stacked { TextRole::Caption } else { TextRole::Body })
                    .number_of_lines(1)
                    .when(vertical, |t| t.flex_1())
                    .text_color(tone(Role::Foreground))
            }))
    };
    let margin = untracked(metrics).margin;
    nsh_base::tabs()
        .accessibility_label(label.into())
        .when(vertical, |t| t.flex_col().gap_1().p_2())
        .when(!vertical && !bar, |t| t.flex_row().items_center().justify_center().gap_1().px(px(margin)).py_1())
        .when(bar, |t| t.flex_row().items_center().gap_1().px_2().py_1().pb_safe_area())
        .children(items.into_iter().map(item))
}
