//! Settings and form pieces: a group of any rows with a live footer, rows holding a control or
//! a value, a page hero, and the swatch and symbol pickers. Groups look as `section` does in each
//! dialect (inset card, boxed list, card, Material tiles).

use std::rc::Rc;

use nsh_core::prelude::*;

use super::{Icon, IconSize, divider, focus_ring, icon, icon_points};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, color, corner, metrics, person_color,
    platform, tone,
};

/// A footer that may change: a switch's wording, a status.
pub type Footer = Rc<dyn Fn() -> SharedString>;

/// A group of rows under `header`, with `footer` under it. Rows are any elements; each gets the
/// dialect's surface and the hairlines between them.
pub fn group(header: Option<SharedString>, footer: Option<Footer>, rows: Vec<AnyElement>) -> impl IntoElement {
    let p = untracked(platform);
    let margin = untracked(metrics).margin;
    let bordered = matches!(p, Platform::Windows | Platform::Gnome | Platform::MacOs);
    let android = p == Platform::Android;
    let count = rows.len();
    let inset = if p.is_apple() { margin } else { 0.0 };
    let mut children: Vec<AnyElement> = Vec::with_capacity(count * 2);
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 && !android {
            children.push(divider(inset).into_element());
        }
        if android {
            let first = i == 0;
            let last = i + 1 == count;
            children.push(
                view()
                    .rounded(px(4.0))
                    .when(first, |v| v.rounded_t(corner(RadiusRole::Card)))
                    .when(last, |v| v.rounded_b(corner(RadiusRole::Card)))
                    .overflow_hidden()
                    .bg(tone(Role::Card))
                    .child(r)
                    .into_element(),
            );
        } else {
            children.push(r);
        }
    }
    let text_inset = if p == Platform::Ios { margin } else { 4.0 };
    view()
        .gap_2()
        .px(px(margin))
        .child(header.map(|h| {
            text(h)
                .typeset_weight(
                    if p == Platform::Ios { TextRole::Footnote } else { TextRole::Subhead },
                    if p == Platform::Ios { FontWeight::NORMAL } else { FontWeight::SEMIBOLD },
                )
                .text_color(move || {
                    if platform() == Platform::Android { color(Role::Primary) } else { color(Role::MutedForeground) }
                })
                .px(px(text_inset))
                .role(AccessibilityRole::Header)
        }))
        .child((count > 0).then(|| {
            view()
                .gap(px(if android { 2.0 } else { 0.0 }))
                .when(!android, |v| {
                    v.rounded(corner(RadiusRole::Card))
                        .overflow_hidden()
                        .bg(tone(Role::Card))
                        .py(px(if p.is_mobile() { 0.0 } else { 4.0 }))
                })
                .when(bordered, |v| v.border_1().border_color(tone(Role::Border)))
                .children(children)
        }))
        .child(footer.map(|f| {
            text(move || f())
                .typeset(TextRole::Footnote)
                .text_color(tone(Role::MutedForeground))
                .px(px(text_inset))
                .moves_colors(MotionDuration::Base, Ease::Move)
        }))
}

/// The padding of a row's content, as `list_row` pads it.
fn row_shell(p: Platform) -> View {
    let margin = untracked(metrics).margin;
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .min_h(move || px(metrics().row))
        .px(px(if p.is_mobile() { margin } else { 14.0 }))
        .py_2()
}

fn row_title(title: impl Fn() -> SharedString + 'static, subtitle: Option<Footer>) -> impl IntoElement {
    view()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(2.0))
        .child(text(title).typeset(TextRole::Body).text_color(tone(Role::CardForeground)))
        .child(subtitle.map(|s| {
            text(move || s()).typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground)).number_of_lines(2)
        }))
}

/// A row naming a setting, with its control at the end (a switch, a select, a segmented row).
pub fn control_row(title: impl Into<SharedString>, control: impl IntoElement) -> AnyElement {
    let title: SharedString = title.into();
    row_shell(untracked(platform)).child(row_title(move || title.clone(), None)).child(control).into_element()
}

/// [`control_row`] with a second line under the title.
pub fn control_row_with(title: impl Into<SharedString>, subtitle: Footer, control: impl IntoElement) -> AnyElement {
    let title: SharedString = title.into();
    row_shell(untracked(platform)).child(row_title(move || title.clone(), Some(subtitle))).child(control).into_element()
}

/// A row showing a value that can be selected and copied (a server, a device ID).
pub fn value_row(title: impl Into<SharedString>, value: impl Fn() -> SharedString + 'static) -> AnyElement {
    let title: SharedString = title.into();
    row_shell(untracked(platform))
        .child(text(title).typeset(TextRole::Body).text_color(tone(Role::CardForeground)))
        .child(
            text(value)
                .typeset(TextRole::Body)
                .text_color(tone(Role::MutedForeground))
                .selectable(true)
                .number_of_lines(1)
                .flex_1()
                .text_right(),
        )
        .into_element()
}

/// Content that fills a group's row as it is (a field, a key, a code), padded like a row.
pub fn content_row(content: impl IntoElement) -> AnyElement {
    let p = untracked(platform);
    let margin = untracked(metrics).margin;
    view().px(px(if p.is_mobile() { margin } else { 14.0 })).py_3().child(content).into_element()
}

/// The glyph tile a settings row leads with: the symbol on its color, as iOS and macOS Settings
/// draw them; the glyph alone, muted, in the other dialects.
pub fn row_icon(glyph: Icon, fill: Role) -> AnyElement {
    let p = untracked(platform);
    if !p.is_apple() {
        return view().text_color(tone(Role::MutedForeground)).child(icon(glyph, IconSize::Bar)).into_element();
    }
    let side = if p == Platform::Ios { 29.0 } else { 22.0 };
    view()
        .size(px(side))
        .rounded(px(side * 0.24))
        .bg(tone(fill))
        .items_center()
        .justify_center()
        .text_color(tone(Role::PrimaryForeground))
        .child(icon_points(glyph, side * 0.62, true))
        .accessibility_elements_hidden(true)
        .into_element()
}

/// The top of a settings page: a glyph tile or avatar, the title, and a line that may change.
pub fn hero(art: impl IntoElement, title: impl Fn() -> SharedString + 'static, subtitle: Option<Footer>) -> AnyElement {
    let p = untracked(platform);
    view()
        .items_center()
        .gap_2()
        .px(px(untracked(metrics).margin))
        .pt(px(if p.is_mobile() { 8.0 } else { 4.0 }))
        .pb_2()
        .child(art)
        .child(
            text(title)
                .typeset(TextRole::Title)
                .text_color(tone(Role::Foreground))
                .text_center()
                .number_of_lines(2)
                .role(AccessibilityRole::Header),
        )
        .child(subtitle.map(|s| {
            text(move || s())
                .typeset(TextRole::Subhead)
                .text_color(tone(Role::MutedForeground))
                .text_center()
                .accessibility_live_region(|| nsh_core::LiveRegion::Polite)
        }))
        .into_element()
}

/// A large tile holding a glyph, for a hero.
pub fn hero_tile(glyph: impl Fn() -> Icon + 'static, fill: impl Fn() -> Role + 'static) -> AnyElement {
    let side = 64.0;
    let fill = Rc::new(fill);
    view()
        .size(px(side))
        .rounded(px(side * 0.24))
        .bg(move || color(fill()))
        .moves_colors(MotionDuration::Base, Ease::Move)
        .items_center()
        .justify_center()
        .text_color(tone(Role::PrimaryForeground))
        .child(dynamic(move || icon_points(glyph(), side * 0.55, true)))
        .accessibility_elements_hidden(true)
        .into_element()
}

/// The nine account colors as swatches; `selected` is the chosen index. `names` are what screen
/// readers call them.
pub fn swatch_picker(
    names: &'static [&'static str],
    selected: impl Fn() -> usize + Clone + 'static,
    on_select: impl Fn(usize) + Clone + 'static,
) -> impl IntoElement {
    let p = untracked(platform);
    let side = if p.is_mobile() { 32.0 } else { 24.0 };
    view().flex_row().flex_wrap().gap_3().role(AccessibilityRole::Radiogroup).children(names.iter().enumerate().map(
        move |(index, name)| {
            let chosen = selected.clone();
            let is_chosen = move || chosen() == index;
            let pick = on_select.clone();
            nsh_base::button()
                .accessibility_label(*name)
                .role(AccessibilityRole::Radio)
                .selected(is_chosen.clone())
                .on_press(move || pick(index))
                .size(px(side + 6.0))
                .rounded_full()
                .items_center()
                .justify_center()
                .border(px(2.0))
                .border_color(|| AdaptiveColor::TRANSPARENT)
                .selected_style(move |s| s.border_color(move || person_color(index)))
                .moves_colors(MotionDuration::Base, Ease::Move)
                .active(|s| s.opacity(0.7))
                .focus_visible(focus_ring)
                .hit_slop(super::target_slop(side + 6.0))
                .child(
                    view()
                        .size(px(side))
                        .rounded_full()
                        .bg(move || person_color(index))
                        .items_center()
                        .justify_center()
                        .text_color(tone(Role::PrimaryForeground))
                        .child(view().style_when(move || !is_chosen(), |s| s.opacity(0.0)).child(icon_points(
                            Icon::Check,
                            side * 0.5,
                            true,
                        ))),
                )
        },
    ))
}

/// A grid of symbols to choose from; `selected` is the chosen one, `tint` the account's color.
pub fn symbol_picker(
    symbols: Vec<(Icon, SharedString)>,
    selected: impl Fn() -> Icon + Clone + 'static,
    tint: impl Fn() -> usize + Clone + 'static,
    on_select: impl Fn(Icon) + Clone + 'static,
) -> impl IntoElement {
    let p = untracked(platform);
    let side = if p.is_mobile() { 44.0 } else { 32.0 };
    view().flex_row().flex_wrap().gap_2().role(AccessibilityRole::Radiogroup).children(symbols.into_iter().map(
        move |(glyph, name)| {
            let chosen = selected.clone();
            let is_chosen = move || chosen() == glyph;
            let pick = on_select.clone();
            let tint = tint.clone();
            nsh_base::button()
                .accessibility_label(name)
                .role(AccessibilityRole::Radio)
                .selected(is_chosen)
                .on_press(move || pick(glyph))
                .size(px(side))
                .rounded(corner(RadiusRole::Control))
                .items_center()
                .justify_center()
                .bg(tone(Role::Secondary))
                .text_color(tone(Role::SecondaryForeground))
                .selected_style(move |s| {
                    let tint = tint.clone();
                    s.bg(move || person_color(tint())).text_color(tone(Role::PrimaryForeground))
                })
                .moves_colors(MotionDuration::Base, Ease::Move)
                .hover(|s| s.opacity(0.85))
                .active(|s| s.opacity(0.7))
                .focus_visible(focus_ring)
                .child(icon(glyph, IconSize::Inline))
        },
    ))
}

/// A status line under a form: a glyph and one sentence, tinted by how it went.
pub fn status_line(glyph: Icon, tone_role: Role, message: impl Fn() -> SharedString + 'static) -> impl IntoElement {
    view().flex_row().items_center().gap_2().text_color(tone(tone_role)).child(icon(glyph, IconSize::Inline)).child(
        text(message).typeset(TextRole::Footnote).flex_1().accessibility_live_region(|| nsh_core::LiveRegion::Polite),
    )
}

/// Monospaced, selectable text in a well, for a key or code to copy.
pub fn code_well(value: impl Fn() -> SharedString + 'static) -> impl IntoElement {
    view().p_3().rounded(corner(RadiusRole::Field)).bg(tone(Role::Secondary)).child(
        text(value)
            .typeset(TextRole::Body)
            .font_family("monospace")
            .text_color(tone(Role::Foreground))
            .selectable(true),
    )
}

/// A page's scrolling column of groups on its grouped background, as wide as reads well.
pub fn settings_page(content: Vec<AnyElement>) -> impl IntoElement {
    let p = untracked(platform);
    scroll().flex_1().bg(tone(Role::GroupedBackground)).child(
        view()
            .w_full()
            // iPad's form column stays readable; Windows' settings start at the pane's edge.
            .max_w(px(match p {
                Platform::Ios => 700.0,
                Platform::Android => 10_000.0,
                _ => 720.0,
            }))
            .when(p != Platform::Windows, |v| v.self_center())
            .when(p == Platform::Windows, |v| v.self_start())
            .gap(px(if p == Platform::Android { 20.0 } else { 24.0 }))
            .py(px(if p.is_mobile() { 12.0 } else { 20.0 }))
            .pb_safe_area()
            .children(content),
    )
}
