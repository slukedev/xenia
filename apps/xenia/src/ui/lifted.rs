//! Full-window overlays that lift one thing above the page: the message menu on phones (the
//! message with reactions above it and actions under it) and the media viewer.

use std::rc::Rc;

use nsh_base::dialog;
use nsh_core::prelude::*;

use crate::theme::{MotionDuration, Role, enter_motion, motion_tokens, tone};

/// How dark the page behind gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backdrop {
    /// The scrim over a blurred page: menus.
    #[default]
    Dim,
    /// Nearly black: media, where the picture is the page.
    Dark,
}

/// A full-window layer named `label` holding `content`, over a backdrop that fades in while the
/// content rises 8pt from the dialect's enter scale. Escape, back and a press on the backdrop
/// call `on_cancel`.
pub fn lifted(
    label: impl Into<SharedString>,
    backdrop: Backdrop,
    content: impl IntoElement,
    on_cancel: impl Fn() + 'static,
) -> impl IntoElement {
    let m = untracked(motion_tokens);
    let rise = motion().entering(enter_motion(MotionDuration::Slow, m.distance(1), true));
    let fade = motion().entering(enter_motion(MotionDuration::Base, 0.0, false));
    let cancel = Rc::new(on_cancel);
    let cancel_backdrop = cancel.clone();
    dialog()
        .presentation(ModalPresentation::FullScreen)
        .label(label.into())
        .on_cancel(move || cancel())
        .flex_1()
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .bg(tone(match backdrop {
                    Backdrop::Dim => Role::Scrim,
                    Backdrop::Dark => Role::Foreground,
                }))
                .when(backdrop == Backdrop::Dim, |v| v.backdrop_blur(px(12.0)))
                .when(backdrop == Backdrop::Dark, |v| v.opacity(0.94))
                .bind_motion(&fade)
                .on_press(move || cancel_backdrop())
                .accessibility_elements_hidden(true),
        )
        .child(view().flex_1().pt_safe_area().pb_safe_area().bind_motion(&rise).child(content))
}
