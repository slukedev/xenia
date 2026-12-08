//! The emoji picker in Xenia's look: a search field over the emoji in groups, a cell washed
//! where the keys or the pointer are. `nsh_base::EmojiPicker` brings the data, search, keys and
//! screen reader names.

use nsh_base::{EmojiPickerEvent, emoji_picker as base_picker};
use nsh_core::prelude::*;

use super::{Icon, IconSize, icon};
use crate::theme::{Role, TextRole, Typeset, platform, tone};

/// A picker that reports the chosen emoji (with its skin tone) to `on_pick`, and Escape on an
/// empty search to `on_cancel`.
pub fn emoji_picker(on_pick: impl Fn(String) + 'static, on_cancel: impl Fn() + 'static) -> impl IntoElement {
    let mobile = untracked(platform).is_mobile();
    base_picker()
        .placeholder("Search Emoji")
        .accessibility_label("Emoji")
        .auto_focus(!mobile)
        .columns(if mobile { 8 } else { 9 })
        .search_bar_class("flex-row items-center gap-2 px-3 h-10 mx-2 mb-2 rounded-md bg-secondary")
        .search_class("flex-1 text-base text-foreground")
        .list_class(if mobile { "h-[320px]" } else { "h-[300px]" })
        .row_class("px-2")
        .item_class("size-9 items-center justify-center rounded-md text-2xl focus:bg-selection hover:bg-hover active:bg-pressed")
        .group_class("px-3 pt-2 pb-1 text-xs font-semibold text-muted-foreground")
        .search_prefix(view().text_color(tone(Role::MutedForeground)).child(icon(Icon::Search, IconSize::Inline)))
        .empty(
            text("No Emoji Found")
                .typeset(TextRole::Footnote)
                .text_color(tone(Role::MutedForeground))
                .text_center()
                .py_4(),
        )
        .on_select(move |e: &EmojiPickerEvent| {
            if let EmojiPickerEvent::Select(emoji, ..) = e {
                on_pick(emoji.to_string());
            }
        })
        .on_cancel(on_cancel)
        .w(px(if mobile { 340.0 } else { 348.0 }))
}
