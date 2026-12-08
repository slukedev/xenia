//! Menus, context menus, popovers, sheets, dialogs and system alerts.

use std::rc::Rc;

use nsh_base::{SheetEvent, alert_dialog, dialog, menu_item, menu_separator, submenu};
use nsh_core::element::StyleRefinement;
use nsh_core::prelude::*;

use super::{ButtonVariant, Icon, IconSize, StyleIf, button, disclosure, icon};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, cased, color, corner, enter_motion,
    motion_tokens, platform, tone, transition_ms,
};

/// One entry of a menu.
#[derive(Clone)]
pub enum MenuEntry {
    /// A command.
    Item { icon: Option<Icon>, label: SharedString, destructive: bool, disabled: bool, run: Rc<dyn Fn()> },
    /// A choice that stays checked; the menu stays open.
    Check { label: SharedString, checked: Rc<dyn Fn() -> bool>, toggle: Rc<dyn Fn()> },
    /// A line between groups.
    Separator,
    /// A group under one row: cascades beside it on the desktops, a page in the sheet on phones.
    Submenu { icon: Option<Icon>, label: SharedString, entries: Vec<MenuEntry> },
}

impl MenuEntry {
    /// A command.
    pub fn item(icon: Option<Icon>, label: impl Into<SharedString>, run: impl Fn() + 'static) -> Self {
        MenuEntry::Item { icon, label: label.into(), destructive: false, disabled: false, run: Rc::new(run) }
    }

    /// A command that deletes or leaves.
    pub fn destructive(icon: Option<Icon>, label: impl Into<SharedString>, run: impl Fn() + 'static) -> Self {
        MenuEntry::Item { icon, label: label.into(), destructive: true, disabled: false, run: Rc::new(run) }
    }
}

/// `cases`: a command's words, set as the platform cases them; a choice (a person, a mode) is
/// shown as written.
fn entry_row(glyph: Option<Icon>, label: SharedString, destructive: bool, cases: bool) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .flex_1()
        .text_color(move || if destructive { color(Role::Destructive) } else { color(Role::PopoverForeground) })
        .child(glyph.map(|g| icon(g, IconSize::Inline)))
        .child(
            text(move || if cases { SharedString::from(cased(&label)) } else { label.clone() })
                .typeset(TextRole::Body)
                .flex_1()
                .number_of_lines(1),
        )
}

// Menu items are component elements and submenu triggers are views; both take the same look.
macro_rules! shell_look {
    ($item:expr) => {
        $item
            .flex_row()
            .items_center()
            .gap_2()
            .min_h(move || px(menu_row_height()))
            .px_3()
            .rounded(px(match untracked(platform) {
                Platform::Ios => 12.0,
                Platform::Android => 8.0,
                _ => 6.0,
            }))
            .moves_colors(MotionDuration::Instant, Ease::Move)
            .hover(|s| s.bg(tone(Role::Hover)))
            .focus(|s| s.bg(tone(Role::Hover)))
            .active(|s| s.bg(tone(Role::Pressed)))
            .disabled_style(|s| s.opacity(0.4))
    };
}

fn item_shell<E: Styled + ComponentBuilder>(item: E) -> E {
    shell_look!(item)
}

fn view_shell(item: View) -> View {
    shell_look!(item)
}

fn menu_row_height() -> f32 {
    match platform() {
        Platform::Ios => 44.0,
        Platform::Android => 48.0,
        Platform::MacOs => 24.0,
        Platform::Windows => 32.0,
        Platform::Gnome => 34.0,
    }
}

fn entries(list: Vec<MenuEntry>) -> Vec<AnyElement> {
    list.into_iter()
        .map(|entry| match entry {
            MenuEntry::Item { icon: glyph, label, destructive, disabled, run } => {
                item_shell(menu_item().destructive(destructive).disabled(disabled).on_select(move || run()))
                    .child(entry_row(glyph, label, destructive, true))
                    .into_element()
            }
            MenuEntry::Check { label, checked, toggle } => item_shell(
                menu_item()
                    .checked(move || checked())
                    .close_on_select(false)
                    .on_select(move || toggle())
                    .indicator(view().text_color(tone(Role::AccentText)).child(icon(Icon::Check, IconSize::Inline)))
                    .indicator_style(|s| s.opacity(0.0).checked(|s| s.opacity(1.0))),
            )
            .child(entry_row(None, label, false, false))
            .into_element(),
            MenuEntry::Separator => menu_separator().h(px(1.0)).my_1().mx_2().bg(tone(Role::Separator)).into_element(),
            MenuEntry::Submenu { icon: glyph, label, entries: inner } => {
                submenu()
                    .trigger(view_shell(view()).child(entry_row(glyph, label.clone(), false, true)).child(
                        view().text_color(tone(Role::MutedForeground)).child(icon(disclosure(), IconSize::Inline)),
                    ))
                    .back(
                        view_shell(view())
                            .child(icon(Icon::ChevronLeft, IconSize::Inline))
                            .child(text(SharedString::from(cased(&label))).typeset(TextRole::Headline)),
                    )
                    .children(entries(inner))
                    .into_element()
            }
        })
        .collect()
}

/// The popup look shared by menus and popovers: the dialect's popup radius, fill and shadow;
/// grows from 0.96 and slides 4pt in as it opens, fades as it closes.
fn popup_look(s: StyleRefinement) -> StyleRefinement {
    let p = untracked(platform);
    s.p(px(if p.is_mobile() { 6.0 } else { 4.0 }))
        .min_w(px(200.0))
        .rounded(corner(RadiusRole::Popup))
        .bg(tone(Role::Popover))
        .text_color(tone(Role::PopoverForeground))
        .style_if(!p.is_mobile(), |s| s.border_1().border_color(tone(Role::Border)))
        .shadow_xl()
        .transition()
        .duration(transition_ms(MotionDuration::Slow))
        .ease_bezier(0.32, 0.72, 0.0, 1.0)
}

fn popup_start(s: StyleRefinement) -> StyleRefinement {
    let m = untracked(motion_tokens);
    s.opacity(0.0).scale(m.enter_scale()).translate_y(px(-m.distance(0)))
}

fn popup_end(s: StyleRefinement) -> StyleRefinement {
    s.opacity(0.0).duration(transition_ms(MotionDuration::Base))
}

/// A menu opened from `trigger` (a button the caller makes).
pub fn menu(trigger: impl IntoElement, list: Vec<MenuEntry>) -> impl IntoElement {
    nsh_base::menu()
        .offset(px(4.0))
        .popup_style(popup_look)
        .popup_starting_style(popup_start)
        .popup_ending_style(popup_end)
        .trigger(trigger)
        .children(entries(list))
}

/// `target` with a context menu: right click on the desktops, long press on phones.
pub fn context_menu(target: impl IntoElement, list: Vec<MenuEntry>) -> impl IntoElement {
    nsh_base::context_menu()
        .popup_style(popup_look)
        .popup_starting_style(popup_start)
        .popup_ending_style(popup_end)
        .trigger(target)
        .children(entries(list))
}

/// A popover anchored to `trigger` holding `content`.
pub fn popover(trigger: impl IntoElement, content: impl IntoElement) -> impl IntoElement {
    nsh_base::popover()
        .offset(px(6.0))
        .margin(px(8.0))
        .popup_style(|s| popup_look(s).p_3())
        .popup_starting_style(popup_start)
        .popup_ending_style(popup_end)
        .trigger(trigger)
        .child(content)
}

/// A bottom sheet titled `title`, open while `open` holds. On phones it has detents and a
/// grabber; on the desktops it is a panel from the bottom of the window. Android's is at most
/// 640dp wide, centered.
pub fn sheet(
    open: Signal<bool>,
    title: impl Into<SharedString>,
    content: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    let p = untracked(platform);
    let title: SharedString = cased(&title.into()).into();
    nsh_base::sheet()
        .open(move || Some(open.get()))
        .on_open_change(move |e: &SheetEvent| {
            if let SheetEvent::OpenChange(next, _) = e {
                open.set(*next);
            }
        })
        .accessibility_label(title.clone())
        .grabber(p.is_mobile())
        .grabber_style(|s| {
            s.w(px(36.0)).h(px(5.0)).mt_2().self_center().rounded_full().bg(tone(Role::MutedForeground)).opacity(0.5)
        })
        .popup_style(move |s| {
            // Material caps a bottom sheet at 640dp, centered on wide windows.
            let s = if p == Platform::Android { s.max_w(px(640.0)).mx(auto()) } else { s };
            s.rounded_t(corner(RadiusRole::Sheet))
                .bg(tone(if p == Platform::Ios { Role::GroupedBackground } else { Role::Popover }))
                .text_color(tone(Role::PopoverForeground))
                .shadow_xl()
                .pb_safe_area()
        })
        .backdrop_style(|s| s.bg(tone(Role::Scrim)))
        .child(
            view()
                .gap_4()
                .p_4()
                .child(text(title).typeset(TextRole::Headline).text_center().role(AccessibilityRole::Header))
                .child(dynamic(content)),
        )
}

/// A dialog: the scrim fades in and the card rises 8pt from 0.97, on the dialect's enter
/// curve. Escape, back and a press on the scrim call `on_cancel`.
pub fn dialog_card(
    title: impl Into<SharedString>,
    body: impl IntoElement,
    actions: Vec<AnyElement>,
    on_cancel: impl Fn() + 'static,
) -> impl IntoElement {
    let m = untracked(motion_tokens);
    let card = motion().entering(enter_motion(MotionDuration::Slow, m.distance(1), true));
    let scrim = motion().entering(enter_motion(MotionDuration::Base, 0.0, false));
    let title: SharedString = title.into();
    let cancel = Rc::new(on_cancel);
    let cancel_scrim = cancel.clone();
    dialog()
        .presentation(ModalPresentation::FullScreen)
        .label(title.clone())
        .on_cancel(move || cancel())
        .flex_1()
        .items_center()
        .justify_center()
        .p_6()
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .bg(tone(Role::Scrim))
                .bind_motion(&scrim)
                .on_press(move || cancel_scrim())
                .accessibility_elements_hidden(true),
        )
        .child(
            view()
                .bind_motion(&card)
                .w_full()
                .max_w(px(420.0))
                .gap_4()
                .p_6()
                .rounded(corner(RadiusRole::Card))
                .bg(tone(Role::Popover))
                .text_color(tone(Role::PopoverForeground))
                .shadow_xl()
                .child(text(title).typeset(TextRole::Title).role(AccessibilityRole::Header))
                .child(body)
                .child(view().flex_row().justify_end().gap_2().children(actions)),
        )
}

/// Asks the system to confirm a destructive action; resolves `true` when confirmed.
pub async fn confirm(
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    action: impl Into<SharedString>,
) -> bool {
    let answer = alert_dialog()
        .title(title.into())
        .description(message.into())
        .cancel("cancel", cased("Cancel"))
        .destructive("confirm", cased(&action.into()))
        .show()
        .await;
    matches!(answer, Ok(r) if r.action.as_deref() == Some("confirm"))
}

/// A dialog's action button.
pub fn dialog_action(label: impl Into<SharedString>, variant: ButtonVariant, run: impl Fn() + 'static) -> AnyElement {
    button().label(label.into()).variant(variant).on_press(run).into_element()
}
