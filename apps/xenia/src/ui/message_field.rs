//! The message field's look: a multiline input that grows with its text, in the body style, for
//! the composer to put its handlers on.

use nsh_base::{Input, input};
use nsh_core::prelude::*;

use crate::theme::{self, Platform, Role, TextRole, Typeset, metrics, platform, tone};

/// A multiline field showing `placeholder` while empty. Return breaks the line on phones and
/// sends on the desktops, where Shift+Return breaks it.
pub fn message_input(placeholder: impl Into<SharedString>) -> Input {
    let p = untracked(platform);
    let m = untracked(metrics);
    let placeholder: SharedString = placeholder.into();
    input()
        .placeholder(placeholder.to_string())
        .placeholder_color(|| nsh_core::prelude::color(theme::color(Role::MutedForeground)))
        .caret_color(|| nsh_core::prelude::color(theme::color(Role::Primary)))
        .selection_color(|| nsh_core::prelude::color(theme::color(Role::Selection)))
        .multiline(true)
        .submit_behavior(if p.is_mobile() { SubmitBehavior::Newline } else { SubmitBehavior::Submit })
        .label(placeholder)
        .flex_1()
        .min_h(px(m.control[1]))
        .max_h(px(180.0))
        .px_3()
        .py(px(if p == Platform::MacOs { 5.0 } else { 9.0 }))
        .typeset(TextRole::Body)
        .text_color(tone(Role::Foreground))
}
