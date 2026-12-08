//! A choice of one from a list: a popup over the trigger on the desktops, a sheet on phones.

use nsh_base::{SelectEntry, SelectItem};
use nsh_core::prelude::*;

use super::{Icon, IconSize, focus_ring, icon};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, corner, metrics, motion_tokens,
    platform, tone, transition_ms,
};

/// A select of `items` (value, title). `value` is the chosen value; `on_change` reports the next.
pub fn select(
    label: impl Into<SharedString>,
    items: Vec<(SharedString, SharedString)>,
    value: impl Fn() -> Option<SharedString> + Clone + 'static,
    on_change: impl Fn(Option<SharedString>) + 'static,
) -> impl IntoElement {
    let p = untracked(platform);
    let m = untracked(motion_tokens);
    let titles = items.clone();
    let shown = value.clone();
    let title =
        move || shown().and_then(|v| titles.iter().find(|(value, _)| *value == v).map(|(_, title)| title.clone()));
    let bordered = matches!(p, Platform::MacOs | Platform::Windows | Platform::Android);
    let rise = m.distance(0);
    let scale = m.enter_scale();
    let entries: Vec<SelectItem> = items.into_iter().map(|(value, title)| SelectItem::new(value, title)).collect();
    nsh_base::select()
        .items(entries)
        .value(value)
        .on_change(move |next: &Option<SharedString>| {
            if untracked(platform).is_mobile() {
                haptic(Haptic::Selection);
            }
            on_change(next.clone());
        })
        .accessibility_label(label.into())
        .offset(px(4.0))
        .popup_style(move |s| {
            s.p_1()
                .min_w(px(180.0))
                .rounded(corner(RadiusRole::Popup))
                .bg(tone(Role::Popover))
                .text_color(tone(Role::PopoverForeground))
                .border_1()
                .border_color(tone(Role::Border))
                .shadow_lg()
                .transition()
                .duration(transition_ms(MotionDuration::Slow))
        })
        .popup_starting_style(move |s| s.opacity(0.0).scale(scale).translate_y(px(-rise)))
        .popup_ending_style(move |s| s.opacity(0.0).duration(transition_ms(MotionDuration::Base)))
        .item_class("group rounded-md focus:bg-accent disabled:opacity-40")
        .render_item(|item: &SelectEntry| {
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .min_h(move || px(metrics().row.min(44.0)))
                .child(text(item.title.clone()).typeset(TextRole::Body).flex_1().number_of_lines(1))
                .child(
                    view()
                        .app_class(Some(SharedString::from("opacity-0 group-selected:opacity-100")))
                        .text_color(tone(Role::AccentText))
                        .child(icon(Icon::Check, IconSize::Inline)),
                )
        })
        .trigger(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .h(move || px(metrics().control[1]))
                .px_3()
                .rounded(corner(RadiusRole::Control))
                .bg(tone(if bordered { Role::Background } else { Role::Secondary }))
                .when(bordered, |v| v.border_1().border_color(tone(Role::Input)))
                .moves_colors(MotionDuration::Instant, Ease::Move)
                .hover(|s| s.bg(tone(Role::Accent)))
                .active(|s| s.bg(tone(Role::Pressed)))
                .focus_visible(focus_ring)
                .child(
                    text(move || title().unwrap_or_else(|| "Choose".into()))
                        .typeset(TextRole::Body)
                        .flex_1()
                        .number_of_lines(1),
                )
                .child(view().text_color(tone(Role::MutedForeground)).child(icon(Icon::ChevronDown, IconSize::Inline))),
        )
}
