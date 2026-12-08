//! Bars: the desktop title row, toolbars and their groups, and a page header for phones and
//! narrow windows.

use nsh_base::{title_bar, toolbar_group, toolbar_separator};
use nsh_core::GlassEffect;
use nsh_core::prelude::*;

use crate::theme::{Platform, RadiusRole, Role, TextRole, Typeset, corner, platform, tone};

/// The app's part of a desktop window's title row: it moves the window and keeps clear of the
/// system's controls where it meets them. `title` is centered on GNOME and leading elsewhere.
pub fn window_title_bar(
    title: impl Fn() -> SharedString + 'static,
    leading: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
) -> impl IntoElement {
    let surface = match untracked(platform) {
        Platform::Windows => Role::Background,
        _ => Role::Layer,
    };
    window_title_bar_on(surface, title, leading, trailing)
}

/// [`window_title_bar`] on `surface`: a column's own color carried up to the window's top edge
/// (a sidebar's material under the traffic lights), so the bar and its column read as one.
pub fn window_title_bar_on(
    surface: Role,
    title: impl Fn() -> SharedString + 'static,
    leading: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
) -> impl IntoElement {
    let p = untracked(platform);
    let centered = p == Platform::Gnome;
    // The bar's own padding keeps its content clear of the window controls; the gutter goes on
    // a row inside it, so it adds to that padding rather than replacing it.
    title_bar()
        .h(px(match p {
            Platform::MacOs => 52.0,
            Platform::Windows => 48.0,
            _ => 47.0,
        }))
        .bg(tone(surface))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .child(view().flex_row().items_center().gap_1().children(leading))
                .child(
                    text(title)
                        .typeset(if p == Platform::MacOs { TextRole::Headline } else { TextRole::Body })
                        .font_weight(FontWeight::SEMIBOLD)
                        .number_of_lines(1)
                        .flex_1()
                        .when(centered, |t| t.text_center())
                        .role(AccessibilityRole::Header),
                )
                .child(view().flex_row().items_center().gap_1().children(trailing)),
        )
}

/// A page header at the top of a desktop window (a narrow window's stack): it moves the window
/// and keeps clear of the system's window controls, as [`window_title_bar`] does. Phones get
/// `header` as it is.
pub fn top_of_window(surface: Role, header: impl IntoElement) -> AnyElement {
    if untracked(platform).is_mobile() || !is_desktop() {
        return header.into_element();
    }
    title_bar().items_stretch().bg(tone(surface)).child(view().flex_1().min_w(px(0.0)).child(header)).into_element()
}

/// A toolbar of actions: arrow keys move between them, Tab enters at one.
pub fn toolbar(label: impl Into<SharedString>, items: Vec<AnyElement>) -> impl IntoElement {
    nsh_base::toolbar().accessibility_label(label.into()).flex_row().items_center().gap_1().children(items)
}

/// A group of toolbar actions: a glass capsule on iOS (floating chrome), a plain row elsewhere.
pub fn toolbar_cluster(items: Vec<AnyElement>) -> impl IntoElement {
    let glass = untracked(platform) == Platform::Ios;
    toolbar_group()
        .flex_row()
        .items_center()
        .gap(px(if glass { 0.0 } else { 4.0 }))
        .when(glass, |g| g.px_1().rounded_full().glass_effect(GlassEffect::Regular).bg(tone(Role::GlassTint)))
        .children(items)
}

/// A thin rule between toolbar groups.
pub fn toolbar_divider() -> impl IntoElement {
    toolbar_separator().w(px(1.0)).h(px(20.0)).mx_1().bg(tone(Role::Separator))
}

/// A page header for phones and narrow windows: back or leading actions, the title, trailing
/// actions. `large` shows the iOS large title under the bar.
pub fn page_header(
    title: impl Fn() -> SharedString + Clone + 'static,
    leading: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
    large: bool,
) -> impl IntoElement {
    page_header_on(Role::Background, title, leading, trailing, large)
}

/// [`page_header`] on `surface`: grouped pages (settings) put it on `Role::GroupedBackground`, so
/// the bar and the page read as one.
pub fn page_header_on(
    surface: Role,
    title: impl Fn() -> SharedString + Clone + 'static,
    leading: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
    large: bool,
) -> impl IntoElement {
    let p = untracked(platform);
    let large = large && p == Platform::Ios;
    let inline_title = title.clone();
    view()
        .pt_safe_area()
        .bg(tone(surface))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(match p {
                    Platform::Android => 64.0,
                    Platform::Ios => 44.0,
                    _ => 48.0,
                }))
                .px_2()
                .child(view().flex_row().items_center().children(leading))
                .child(
                    text(move || if large { SharedString::default() } else { inline_title() })
                        .typeset(match p {
                            Platform::Android => TextRole::Title,
                            _ => TextRole::Headline,
                        })
                        .number_of_lines(1)
                        .flex_1()
                        .when(p == Platform::Ios || p == Platform::Gnome, |t| t.text_center())
                        .role(AccessibilityRole::Header),
                )
                .child(view().flex_row().items_center().children(trailing)),
        )
        .child(large.then(|| text(title).typeset(TextRole::Display).px_4().pb_2().role(AccessibilityRole::Header)))
}

/// A page header whose title is an element (a conversation's face and name): back or leading
/// actions, the title, trailing actions, at the dialect's bar height. The title names itself to
/// screen readers (a header).
pub fn page_header_titled(
    title: impl IntoElement,
    leading: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
) -> impl IntoElement {
    let p = untracked(platform);
    // iOS and GNOME center the title between equal sides; the others lead with it.
    let centered = matches!(p, Platform::Ios | Platform::Gnome);
    let side = |items: Vec<AnyElement>, end: bool| {
        view()
            .flex_row()
            .items_center()
            .when(centered, |v| v.flex_1())
            .when(centered && end, |v| v.justify_end())
            .children(items)
    };
    view().pt_safe_area().bg(tone(Role::Background)).child(
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .min_h(px(match p {
                Platform::Android => 64.0,
                Platform::Ios => 52.0,
                _ => 48.0,
            }))
            .px_2()
            .py_1()
            .child(side(leading, false))
            .child(
                view()
                    .flex_row()
                    .min_w(px(0.0))
                    .when(centered, |v| v.justify_center().flex_shrink(1.0))
                    .when(!centered, |v| v.flex_1().px_1())
                    .child(title),
            )
            .child(side(trailing, true)),
    )
}

/// A floating bar of tabs at the bottom (iOS Liquid Glass, Material navigation bar): one per
/// destination, icon and label, the selected one filled.
pub fn tab_bar(items: Vec<AnyElement>) -> impl IntoElement {
    let p = untracked(platform);
    let glass = p == Platform::Ios;
    view()
        .flex_row()
        .items_center()
        .justify_around()
        .role(AccessibilityRole::Tablist)
        .when(glass, |v| {
            v.mx_4()
                .mb_2()
                .h(px(62.0))
                .px_2()
                .rounded_full()
                .glass_effect(GlassEffect::Regular)
                .bg(tone(Role::GlassTint))
                .shadow_lg()
        })
        .when(!glass, |v| v.h(px(80.0)).bg(tone(Role::Layer)).rounded(corner(RadiusRole::Row)))
        .children(items)
}
