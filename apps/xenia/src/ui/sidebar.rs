//! Sidebar and navigation pane items, filter chips, category buttons, notice banners and text
//! with marked matches.

use std::rc::Rc;

use nsh_core::prelude::*;

use super::{Icon, IconSize, focus_ring, icon, icon_points, target_slop};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, color, corner, metrics, person_color,
    platform, tone,
};

/// What a sidebar item's icon is drawn in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ItemTint {
    /// The accent, as the system's own sidebar items.
    Accent,
    /// An account's or category's color (`theme::person_color`).
    Person(usize),
}

impl ItemTint {
    fn color(self) -> AdaptiveColor {
        match self {
            ItemTint::Accent => color(Role::Primary),
            ItemTint::Person(i) => person_color(i),
        }
    }
}

/// An item of the sidebar (Mac, GNOME, iPad), the navigation pane (Windows) or the rail
/// (Android). `collapsed` shows the icon alone (Windows' compact pane, Android's rail).
pub fn sidebar_item(
    glyph: Icon,
    tint: ItemTint,
    title: impl Into<SharedString>,
    count: impl Fn() -> u32 + 'static,
    selected: impl Fn() -> bool + Clone + 'static,
    collapsed: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let p = untracked(platform);
    let title: SharedString = title.into();
    let height = match p {
        Platform::MacOs => 28.0,
        Platform::Windows => 36.0,
        Platform::Gnome => 38.0,
        Platform::Android => 56.0,
        Platform::Ios => 44.0,
    };
    let pill = p == Platform::Windows;
    let is_selected = selected.clone();
    let glyph_selected = selected.clone();
    let inverts = matches!(p, Platform::MacOs | Platform::Ios);
    let count = Rc::new(count);
    let count_label = count.clone();
    let shows_count = count.clone();
    let label_title = title.clone();
    nsh_base::button()
        .selected(selected)
        .accessibility_label(move || {
            let n = count_label();
            if n > 0 { SharedString::from(format!("{label_title}, {n} unread")) } else { label_title.clone() }
        })
        .on_press(on_press)
        .hit_slop(target_slop(height))
        .relative()
        .flex_row()
        .items_center()
        .gap(px(if p == Platform::MacOs { 7.0 } else { 12.0 }))
        .h(px(height))
        .px(px(if collapsed {
            0.0
        } else if p == Platform::MacOs {
            8.0
        } else {
            12.0
        }))
        .when(collapsed, |b| b.justify_center())
        .rounded(match p {
            Platform::Android => px(height / 2.0).into(),
            Platform::Gnome => px(6.0).into(),
            Platform::Windows => px(4.0).into(),
            _ => corner(RadiusRole::Row)(),
        })
        .text_color(tone(Role::SidebarForeground))
        .moves_colors(MotionDuration::Instant, Ease::Move)
        .hover(|s| s.bg(tone(Role::Hover)))
        .active(|s| s.bg(tone(Role::Pressed)))
        .selected_style(move |s| {
            let s = s.bg(tone(Role::Selection));
            if p == Platform::MacOs || p == Platform::Ios { s.text_color(tone(Role::SelectionForeground)) } else { s }
        })
        .focus_visible(focus_ring)
        .child(pill.then(|| {
            view()
                .absolute()
                .left(px(0.0))
                .w(px(3.0))
                .h(px(16.0))
                .rounded_full()
                .bg(tone(Role::Primary))
                .style_when(move || !is_selected(), |s| s.opacity(0.0).scale(0.5))
                .moves_all(MotionDuration::Base, Ease::Move)
        }))
        .child(
            view()
                .text_color(move || {
                    // On a filled selection the glyph takes the selection's foreground, as Finder's do.
                    if inverts && glyph_selected() { tone(Role::SelectionForeground)() } else { tint.color() }
                })
                .child(icon_points(glyph, if p == Platform::MacOs { 16.0 } else { 20.0 }, false)),
        )
        .child((!collapsed).then(|| text(title.clone()).typeset(TextRole::Body).number_of_lines(1).flex_1()))
        .child((!collapsed).then(|| {
            let count = count.clone();
            when(
                move || shows_count() > 0,
                move || {
                    let count = count.clone();
                    text(move || count().to_string())
                        .typeset(TextRole::Footnote)
                        .tabular_nums()
                        .text_color(tone(Role::MutedForeground))
                },
            )
        }))
}

/// A sidebar's section heading (Accounts, Categories).
pub fn sidebar_heading(title: impl Into<SharedString>) -> impl IntoElement {
    let p = untracked(platform);
    text(title.into())
        .typeset_weight(if p == Platform::MacOs { TextRole::Caption } else { TextRole::Subhead }, FontWeight::SEMIBOLD)
        .text_color(tone(Role::MutedForeground))
        .px(px(if p == Platform::MacOs { 10.0 } else { 14.0 }))
        .pt_4()
        .pb_1()
        .role(AccessibilityRole::Header)
}

/// A filter in effect, removable: its icon, its name and a cross.
pub fn filter_chip(glyph: Icon, label: impl Into<SharedString>, on_remove: impl Fn() + 'static) -> impl IntoElement {
    let label: SharedString = label.into();
    nsh_base::button()
        .accessibility_label(SharedString::from(format!("{label}, clear filter")))
        .on_press(on_remove)
        .hit_slop(target_slop(30.0))
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(px(30.0))
        .px_3()
        .rounded_full()
        .bg(tone(Role::Accent))
        .text_color(tone(Role::AccentText))
        .moves_all(MotionDuration::Fast, Ease::Move)
        .active(|s| s.opacity(0.7))
        .focus_visible(focus_ring)
        .child(icon_points(glyph, 14.0, false))
        .child(text(label).typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD))
        .child(icon_points(Icon::Close, 11.0, false))
}

/// A category button over the merged list (Mail's): the chosen one filled with its color and
/// named, the others only their symbol.
pub fn category_button(
    glyph: Icon,
    tint: ItemTint,
    label: impl Into<SharedString>,
    selected: impl Fn() -> bool + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label: SharedString = label.into();
    let shown = selected.clone();
    let filled = selected.clone();
    let ink = selected.clone();
    nsh_base::button()
        .selected(selected)
        .accessibility_label(label.clone())
        .on_press(move || {
            if untracked(platform).is_mobile() {
                haptic(Haptic::Selection);
            }
            on_press();
        })
        .hit_slop(target_slop(36.0))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .h(px(36.0))
        .min_w(px(54.0))
        .px_4()
        .rounded_full()
        .bg(move || if filled() { tint.color() } else { color(Role::Muted) })
        .text_color(move || if ink() { color(Role::PrimaryForeground) } else { tint.color() })
        .moves_all(MotionDuration::Base, Ease::Move)
        .active(|s| s.opacity(0.8))
        .focus_visible(focus_ring)
        .child(icon(glyph, IconSize::Inline))
        .child(when(shown, move || {
            text(label.clone()).typeset_weight(TextRole::Body, FontWeight::SEMIBOLD).number_of_lines(1)
        }))
}

/// A notice at the top of a list: the connection, an account that needs signing in again.
pub fn notice_banner(
    glyph: Icon,
    tint: Role,
    title: impl Into<SharedString>,
    message: Option<SharedString>,
    action: Option<AnyElement>,
) -> impl IntoElement {
    let p = untracked(platform);
    let m = untracked(metrics);
    view()
        .flex_row()
        .items_start()
        .gap_3()
        .mx(px(if p.is_mobile() { m.margin } else { 10.0 }))
        .my_1()
        .p_3()
        .rounded(corner(RadiusRole::Card))
        .bg(tone(Role::Muted))
        .role(AccessibilityRole::Alert)
        .child(view().pt(px(1.0)).text_color(tone(tint)).child(icon(glyph, IconSize::Inline)))
        .child(
            view()
                .flex_1()
                .gap_1()
                .child(text(title.into()).typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD))
                .child(message.map(|msg| text(msg).typeset(TextRole::Footnote).text_color(tone(Role::MutedForeground))))
                .child(action.map(|a| view().pt_1().flex_row().child(a))),
        )
}

/// Text with the words that matched a search in bold and the foreground color, the rest muted.
pub fn marked_text(runs: Vec<(String, bool)>, role: TextRole, lines: u32) -> impl IntoElement {
    text("").typeset(role).text_color(tone(Role::MutedForeground)).number_of_lines(lines).children(
        runs.into_iter().map(|(run, matched)| {
            if matched { text(run).font_weight(FontWeight::BOLD).text_color(tone(Role::Foreground)) } else { text(run) }
        }),
    )
}

/// A pressable row around content the caller draws (a search result), with the dialect's press
/// and hover washes.
pub fn press_row(
    label: impl Into<SharedString>,
    on_press: impl Fn() + 'static,
    content: impl IntoElement,
) -> impl IntoElement {
    let p = untracked(platform);
    let m = untracked(metrics);
    nsh_base::button()
        .accessibility_label(label.into())
        .on_press(on_press)
        .flex_row()
        .items_center()
        .min_h(px(m.min_target.max(48.0)))
        .px(px(if p.is_mobile() { m.margin } else { 10.0 }))
        .moves_colors(MotionDuration::Instant, Ease::Move)
        .when(!p.is_mobile(), |b| b.hover(|s| s.bg(tone(Role::Hover))))
        .active(|s| s.bg(tone(Role::Pressed)))
        .focus_visible(focus_ring)
        .child(content)
}

/// A search field that opens search elsewhere when pressed (the phone list's field, which
/// pushes the search page): the search field's look, no keyboard of its own.
pub fn search_trigger(placeholder: impl Into<SharedString>, on_press: impl Fn() + 'static) -> impl IntoElement {
    let p = untracked(platform);
    let placeholder: SharedString = placeholder.into();
    nsh_base::button()
        .accessibility_label(placeholder.clone())
        .role(AccessibilityRole::Search)
        .on_press(on_press)
        .flex_row()
        .items_center()
        .gap_2()
        .h(px(match p {
            Platform::Ios => 36.0,
            Platform::Android => 56.0,
            _ => untracked(metrics).field,
        }))
        .px_3()
        .when(p == Platform::Android, |b| b.rounded_full())
        .when(p != Platform::Android, |b| b.rounded(corner(RadiusRole::Field)))
        .bg(tone(match p {
            Platform::Android => Role::Layer,
            _ => Role::Secondary,
        }))
        .text_color(tone(Role::MutedForeground))
        .moves_colors(MotionDuration::Instant, Ease::Move)
        .active(|s| s.opacity(0.7))
        .focus_visible(focus_ring)
        .child(icon(Icon::Search, IconSize::Inline))
        .child(text(placeholder).typeset(TextRole::Body).flex_1().number_of_lines(1))
}

/// A tab of a bottom tab bar or navigation bar: icon over label, the selected one in the accent.
pub fn tab_item(
    glyph: Icon,
    label: impl Into<SharedString>,
    selected: impl Fn() -> bool + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    tab_item_counted(glyph, label, || 0, selected, on_press)
}

/// A tab with its unread count on the glyph's corner, as the system tab bars badge.
pub fn tab_item_counted(
    glyph: Icon,
    label: impl Into<SharedString>,
    count: impl Fn() -> u32 + Clone + 'static,
    selected: impl Fn() -> bool + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = label.into();
    let named = label.clone();
    let counted = count.clone();
    let ink = selected.clone();
    nsh_base::tab()
        .selected(selected)
        .on_press(move |_: &()| {
            if untracked(platform).is_mobile() {
                haptic(Haptic::Selection);
            }
            on_press();
        })
        .flex_1()
        .min_h(px(48.0))
        .items_center()
        .justify_center()
        .gap(px(2.0))
        .moves_colors(MotionDuration::Base, Ease::Move)
        .text_color(move || if ink() { color(Role::AccentText) } else { color(Role::MutedForeground) })
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            Some(match counted() {
                0 => named.clone(),
                n => SharedString::from(format!("{named}, {n} unread")),
            })
        })
        .child(
            view()
                .child(icon(glyph, IconSize::Bar))
                .child(view().absolute().top(px(-6.0)).left(px(14.0)).child(super::count_badge(count, false))),
        )
        .child(text(label).typeset(TextRole::Caption).number_of_lines(1))
}
