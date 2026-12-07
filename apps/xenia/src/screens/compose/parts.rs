//! New Message's own pieces: Mail's header rows (a label in a column, then the line), the bare
//! field they hold, and the recipient token. Drawn from theme tokens only; they belong in `ui`
//! once its module list can take them (see the report).

use nsh_base::{Input, input};
use nsh_core::prelude::*;

use crate::theme::{
    self, Ease, MotionDuration, Moves, Role, TextRole, Typeset, enter_motion, metrics, motion_tokens, platform, tone,
};
use crate::ui::{Icon, icon_points};

/// The page margin of the dialect, which the header rows and the suggestions share.
pub fn margin() -> f32 {
    if untracked(platform).is_mobile() { untracked(metrics).margin } else { 16.0 }
}

/// A header line: `label` in a fixed column, then `content`, at least a row tall.
pub fn header_row(label: &'static str, content: impl IntoElement) -> View {
    let p = untracked(platform);
    view()
        .flex_row()
        .items_start()
        .gap_2()
        .px(px(margin()))
        .min_h(px(if p.is_mobile() { 44.0 } else { 40.0 }))
        .child(text(label).typeset(TextRole::Body).text_color(tone(Role::MutedForeground)).mt(px(if p.is_mobile() {
            11.0
        } else {
            9.0
        })))
        .child(view().flex_1().min_h(px(if p.is_mobile() { 44.0 } else { 40.0 })).justify_center().child(content))
}

/// A field with no box, as Mail's To and Subject lines: it reads as part of its row.
pub fn bare_input(label: impl Into<SharedString>, placeholder: impl Into<SharedString>) -> Input {
    let label: SharedString = label.into();
    let placeholder: SharedString = placeholder.into();
    input()
        .placeholder(placeholder.to_string())
        .placeholder_color(|| nsh_core::prelude::color(theme::color(Role::MutedForeground)))
        .caret_color(|| nsh_core::prelude::color(theme::color(Role::Primary)))
        .selection_color(|| nsh_core::prelude::color(theme::color(Role::Selection)))
        .label(label)
        .h(px(32.0))
        .typeset(TextRole::Body)
        .text_color(tone(Role::Foreground))
}

/// A person in the To line: a capsule tinted with the accent color, as Mail's; selected (Backspace, or a press)
/// it fills, and offers its remove button. New ones grow in from where their words started.
pub fn token(
    name: impl Fn() -> SharedString + Clone + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_select: impl Fn() + 'static,
    on_remove: impl Fn() + 'static,
) -> impl IntoElement {
    let m = untracked(motion_tokens);
    let grow = motion().entering(enter_motion(MotionDuration::Fast, 0.0, true));
    let label = name.clone();
    let remove_name = name.clone();
    let mobile = untracked(platform).is_mobile();
    let press = m.press_scale(false);
    let on_remove = std::rc::Rc::new(on_remove);
    nsh_base::button()
        .on_press(on_select)
        .accessibility_label(move || Some(label()))
        .selected(selected)
        .bind_motion(&grow)
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(if mobile { 30.0 } else { 26.0 }))
        .my(px(if mobile { 7.0 } else { 6.0 }))
        .mr_1()
        .pl(px(10.0))
        .pr(move || px(if selected() { 4.0 } else { 10.0 }))
        .rounded_full()
        .bg(move || if selected() { theme::color(Role::Primary) } else { theme::color(Role::Primary).opacity(0.16) })
        .text_color(
            move || if selected() { theme::color(Role::PrimaryForeground) } else { theme::color(Role::Foreground) },
        )
        .moves_colors(MotionDuration::Fast, Ease::Move)
        .active(move |s| s.scale(press))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(tone(Role::FocusOuter)).outline_offset(px(1.0)))
        .child(text(name).typeset(TextRole::Subhead).number_of_lines(1))
        .child(when(selected, move || {
            let remove = on_remove.clone();
            let remove_name = remove_name.clone();
            nsh_base::button()
                .on_press(move || remove())
                .accessibility_label(move || Some(SharedString::from(super::copy::remove(&remove_name()))))
                .hit_slop(EdgeInsets::all(px(10.0)))
                .size(px(20.0))
                .rounded_full()
                .items_center()
                .justify_center()
                .child(icon_points(Icon::Close, 12.0, false))
        }))
}
