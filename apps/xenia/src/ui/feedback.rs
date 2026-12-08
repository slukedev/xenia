//! Waiting and nothing-yet: spinner, progress bar, skeleton, empty state.

use std::cell::OnceCell;

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use super::{Icon, IconSize, icon};
use crate::theme::{Ease, MotionDuration, Moves, RadiusRole, Role, TextRole, Typeset, corner, tone};

/// The spinner's arc: a progress glyph of the app's own, drawn in the text color.
const ARC: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round"><path d="M12 3a9 9 0 1 0 9 9"/></svg>"#;

thread_local! {
    static ARC_SRC: OnceCell<ImageSrc> = const { OnceCell::new() };
}

/// A turning arc for work of unknown length. It exists only while work runs, so it never turns
/// idle; it keeps turning under Reduce Motion, as the platforms' own do.
pub fn spinner(size: IconSize) -> Svg {
    let src = ARC_SRC.with(|cell| cell.get_or_init(|| ImageSrc::svg_markup(ARC)).clone());
    svg(src)
        .size(move || -> Length { px(size.points()).into() })
        .flex_shrink_0()
        .animate_spin()
        .role(AccessibilityRole::Progressbar)
        .label("Loading")
}

/// A progress bar: `value` from 0 to 1, or `None` while the length of the work is unknown.
pub fn progress_bar(
    value: impl Fn() -> Option<f32> + Clone + 'static,
    label: impl Into<SharedString>,
) -> impl IntoElement {
    let known = value.clone();
    let indeterminate = move || value().is_none();
    nsh_base::progress()
        .value(move || known().unwrap_or(0.0).clamp(0.0, 1.0) * 100.0)
        .indeterminate(indeterminate.clone())
        .accessibility_label(label.into())
        .w_full()
        .track_style(|s| s.h(px(4.0)).w_full().rounded_full().overflow_hidden().bg(tone(Role::Muted)))
        .indicator_style(move |s| {
            s.h_full()
                .rounded_full()
                .bg(tone(Role::Primary))
                .moves_all(MotionDuration::Base, Ease::Move)
                .style_when(indeterminate, |s| s.w(relative(0.35)).animate_pulse())
        })
}

/// A skeleton's shape.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SkeletonShape {
    /// A line of text `width` wide (a share of its row, 0 to 1).
    Line(f32),
    /// A circle `points` across: an avatar.
    Circle(f32),
    /// A block `height` points tall: a bubble, an image.
    Block(f32),
}

/// A placeholder in the shape of what is loading. It pulses slowly, still under Reduce Motion.
pub fn skeleton(shape: SkeletonShape) -> View {
    let base = view()
        .bg(tone(Role::Skeleton))
        .accessibility_elements_hidden(true)
        .when(!untracked(reduce_motion), |v| v.animate_pulse());
    match shape {
        SkeletonShape::Line(share) => base.h(px(12.0)).w(relative(share.clamp(0.05, 1.0))).rounded_full(),
        SkeletonShape::Circle(points) => base.size(px(points)).rounded_full().flex_shrink_0(),
        SkeletonShape::Block(height) => base.h(px(height)).w_full().rounded(corner(RadiusRole::Card)),
    }
}

/// What a view shows when it has nothing: an icon, a title, a line of help and an optional
/// action. Copy is short: the title names what is missing, the line says how to get it.
pub fn empty_state(
    glyph: Icon,
    title: impl Into<SharedString>,
    message: Option<SharedString>,
    action: Option<AnyElement>,
) -> impl IntoElement {
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_3()
        .p_8()
        .child(view().text_color(tone(Role::MutedForeground)).child(icon(glyph, IconSize::Hero)))
        .child(text(title.into()).typeset(TextRole::Title).text_center().role(AccessibilityRole::Header))
        .child(message.map(|m| {
            text(m).typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground)).text_center().max_w(px(320.0))
        }))
        .child(action.map(|a| view().pt_2().child(a)))
}
