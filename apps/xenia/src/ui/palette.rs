//! A command palette's surface: a card near the top of the window over a scrim, as Spotlight
//! and Open Quickly sit. The scrim fades in and the card rises 8pt from 0.97; Escape, back and a
//! press on the scrim call `on_cancel`.

use std::rc::Rc;

use nsh_base::{CommandElement, command, dialog};
pub use nsh_base::{CommandEntry, CommandItem};
use nsh_core::prelude::*;

use crate::theme::{MotionDuration, Platform, RadiusRole, Role, corner, enter_motion, motion_tokens, platform, tone};
use crate::ui::{Icon, IconSize, icon};

pub fn palette_card(
    label: impl Into<SharedString>,
    content: impl IntoElement,
    on_cancel: impl Fn() + 'static,
) -> impl IntoElement {
    let m = untracked(motion_tokens);
    let card = motion().entering(enter_motion(MotionDuration::Slow, m.distance(1), true));
    let scrim = motion().entering(enter_motion(MotionDuration::Base, 0.0, false));
    let cancel = Rc::new(on_cancel);
    let cancel_scrim = cancel.clone();
    dialog()
        .presentation(ModalPresentation::FullScreen)
        .label(label.into())
        .on_cancel(move || cancel())
        .flex_1()
        .items_center()
        .pt(px(72.0))
        .px_6()
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .bg(tone(Role::Scrim))
                .opacity(0.5)
                .bind_motion(&scrim)
                .on_press(move || cancel_scrim())
                .accessibility_elements_hidden(true),
        )
        .child(
            view()
                .bind_motion(&card)
                .w_full()
                .max_w(px(640.0))
                .p_1()
                .rounded(corner(RadiusRole::Popup))
                .bg(tone(Role::Popover))
                .text_color(tone(Role::PopoverForeground))
                .border_1()
                .border_color(tone(Role::Border))
                .shadow_xl()
                .child(content),
        )
}

/// A page over the whole app (Settings on phones): iOS's page sheet, which leaves the app
/// visible above it and swipes down to close; elsewhere it covers the screen, rising from below,
/// and back (the gesture, Android's button, Escape) closes it. The content draws its own header.
pub fn modal_page(
    label: impl Into<SharedString>,
    content: impl IntoElement,
    on_cancel: impl Fn() + 'static,
) -> impl IntoElement {
    let p = untracked(platform);
    let m = untracked(motion_tokens);
    let rise = motion().entering(enter_motion(MotionDuration::Slow, m.distance(3), false));
    dialog()
        .presentation(if p == Platform::Ios { ModalPresentation::PageSheet } else { ModalPresentation::FullScreen })
        .label(label.into())
        .on_cancel(on_cancel)
        .flex_1()
        .child(
            view()
                .flex_1()
                .bind_motion(&rise)
                .bg(tone(if p == Platform::Ios { Role::GroupedBackground } else { Role::Background }))
                .text_color(tone(Role::Foreground))
                .child(content),
        )
}

/// The palette's search and results: a field with the search glyph over grouped rows the arrow
/// keys walk (the highlight is the list's selection fill, hover its wash), Return chooses and
/// Escape cancels. The caller owns the query and the items (`filterable(false)`: it filters),
/// and draws each row's content with `render`; `label` names the field and the list.
pub fn command_palette(
    label: impl Into<SharedString>,
    items: impl Fn() -> Vec<CommandItem> + 'static,
    query: impl Fn() -> SharedString + 'static,
    on_query_change: impl Fn(&SharedString) + 'static,
    render: impl Fn(&CommandEntry) -> AnyElement + 'static,
) -> CommandElement {
    let label: SharedString = label.into();
    command()
        .items(items)
        .filterable(false)
        .query(move || Some(query()))
        .on_query_change(move |q: &SharedString| on_query_change(q))
        .placeholder(label.clone())
        .accessibility_label(label)
        .auto_focus(true)
        .separator(false)
        .search_bar_class("flex-row items-center gap-2 px-3 h-11")
        .search_class("flex-1 text-base")
        .list_class("max-h-[420px]")
        .item_class("flex-col items-stretch justify-center min-w-0 rounded-md mx-1 focus:bg-selection hover:bg-hover")
        .group_class("px-3 pt-3 pb-1 text-xs font-semibold text-muted-foreground")
        .search_prefix(view().text_color(tone(Role::MutedForeground)).child(icon(Icon::Search, IconSize::Inline)))
        .render_item(move |entry: &CommandEntry| {
            view().flex_row().items_center().flex_1().min_w(px(0.0)).px_2().py(px(6.0)).child(render(entry))
        })
}
