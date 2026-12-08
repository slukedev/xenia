//! A conversation's row in the lists: avatar, name, time, a line or two of its latest message,
//! and its unread, mention and muted marks. Rows are built per item (lists rebuild a recycled
//! cell when its conversation changes), so the values here are plain; only the selection follows
//! a binding.

use std::rc::Rc;

use nsh_core::prelude::*;

use super::{Icon, IconSize, SkeletonShape, SwipeAction, focus_ring, icon, icon_points, skeleton};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, corner, metrics, platform, tone,
};

/// What the row's leading mark says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnreadMark {
    #[default]
    None,
    Unread,
    /// Someone mentioned you: shown even when muted.
    Mention,
}

/// Words before the preview, in their own color: "Draft", "Not Delivered".
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewLead {
    pub text: SharedString,
    pub tone: Role,
}

/// A conversation as its row draws it.
pub struct ConversationRowData {
    pub name: SharedString,
    pub preview: SharedString,
    pub preview_lead: Option<PreviewLead>,
    /// A glyph before the preview for media (photo, file, voice).
    pub preview_icon: Option<Icon>,
    pub time: SharedString,
    pub unread: UnreadMark,
    pub muted: bool,
    pub pinned: bool,
    /// `Some(public)` for a room: its marker beside the name.
    pub room: Option<bool>,
    /// Keep the unread column even while this row has no mark, so names line up.
    pub reserve_mark: bool,
    pub avatar: AnyElement,
    /// Shown under the preview: an invitation's Accept and Decline.
    pub footer: Option<AnyElement>,
    /// What screen readers say for the whole row.
    pub accessibility_label: SharedString,
}

/// A conversation row. `selected` follows the open conversation on wide layouts.
pub fn conversation_row(
    data: ConversationRowData,
    selected: impl Fn() -> bool + Clone + 'static,
    on_press: impl Fn() + 'static,
    swipe_leading: Vec<SwipeAction>,
    swipe_trailing: Vec<SwipeAction>,
) -> AnyElement {
    let p = untracked(platform);
    let m = untracked(metrics);
    let apple = p.is_apple();
    let lines = if apple { 2 } else { 1 };
    let unread = data.unread != UnreadMark::None;
    // Material lists set read conversations in the regular weight and unread ones bold, name and
    // preview alike; the others keep a semibold name.
    let android = p == Platform::Android;
    let name_weight = match (unread, apple, android) {
        (true, false, _) => FontWeight::BOLD,
        (false, _, true) => FontWeight::NORMAL,
        _ => FontWeight::SEMIBOLD,
    };
    let windows_pill = p == Platform::Windows;
    let is_selected = selected.clone();
    let swipes = p.is_mobile() && !(swipe_leading.is_empty() && swipe_trailing.is_empty());
    let mark = mark_column(data.unread, data.reserve_mark || unread, apple);
    // iOS separates rows with a hairline from the text to the trailing edge, as Messages does.
    let separated = p == Platform::Ios;
    let text_x = signal(0.0_f32);

    let top = view()
        .flex_row()
        .items_center()
        .gap_1()
        .child(text(data.name.clone()).typeset_weight(TextRole::Body, name_weight).number_of_lines(1).flex_shrink(1.0))
        .child(data.room.map(|public| {
            view().text_color(tone(Role::MutedForeground)).child(icon_points(
                if public { Icon::Globe } else { Icon::Hash },
                13.0,
                false,
            ))
        }))
        .child(view().flex_1())
        .child(
            data.pinned
                .then(|| view().text_color(tone(Role::MutedForeground)).child(icon_points(Icon::Pin, 13.0, false))),
        )
        .child(text(data.time.clone()).typeset(TextRole::ListTime).tabular_nums().number_of_lines(1).text_color(
            if unread && p == Platform::Android { tone(Role::AccentText) } else { tone(Role::MutedForeground) },
        ))
        .child((p == Platform::Ios).then(|| {
            view().text_color(tone(Role::MutedForeground)).opacity(0.5).child(icon_points(
                super::disclosure(),
                12.0,
                false,
            ))
        }));

    let preview = text("")
        .typeset(TextRole::ListPreview)
        .text_color(if unread && !apple { tone(Role::Foreground) } else { tone(Role::MutedForeground) })
        .when(unread && android, |t| t.font_weight(FontWeight::SEMIBOLD))
        .number_of_lines(lines)
        .flex_1()
        .child(
            data.preview_lead.clone().map(|lead| {
                text(format!("{} ", lead.text)).text_color(tone(lead.tone)).font_weight(FontWeight::SEMIBOLD)
            }),
        )
        .child(data.preview_icon.map(|glyph| icon_points(glyph, 14.0, false)))
        .child(text(if data.preview_icon.is_some() { format!(" {}", data.preview) } else { data.preview.to_string() }));

    let second = view()
        .flex_row()
        .items_start()
        .gap_2()
        .child(preview)
        .child(data.muted.then(|| {
            view().pt(px(2.0)).text_color(tone(Role::MutedForeground)).child(icon_points(Icon::Mute, 14.0, false))
        }))
        .child((!apple && unread).then(|| trailing_mark(data.unread)));

    let content = view()
        .flex_1()
        .flex_row()
        .items_center()
        .gap(px(if apple { 10.0 } else { 12.0 }))
        .pl(px(if apple {
            4.0
        } else if p.is_mobile() {
            m.margin
        } else {
            10.0
        }))
        .pr(px(if p.is_mobile() { m.margin } else { 10.0 }))
        .py(px(if p.is_mobile() { 8.0 } else { 6.0 }))
        .min_w(px(0.0))
        .child(mark)
        .child(data.avatar)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .when(separated, |v| v.on_layout(move |b: &Bounds<Points>| text_x.set(b.origin.x.0)))
                .child(top)
                .child(second)
                .child(data.footer.map(|f| view().pt_1().child(f))),
        );

    let row = nsh_base::button()
        .selected(selected.clone())
        .accessibility_label(data.accessibility_label.clone())
        .on_press(on_press)
        .relative()
        .flex_row()
        .items_center()
        .min_h(px(m.conversation_row))
        .when(!p.is_mobile(), |b| b.mx(px(6.0)).rounded(corner(RadiusRole::Row)))
        .bg(tone(Role::Background))
        .moves_colors(MotionDuration::Instant, Ease::Move)
        .when(!p.is_mobile(), |b| b.hover(|s| s.bg(tone(Role::Hover))))
        .active(|s| s.bg(tone(Role::Pressed)))
        .selected_style(move |s| {
            let s = s.bg(tone(Role::Selection));
            if p == Platform::MacOs { s.text_color(tone(Role::SelectionForeground)) } else { s }
        })
        .focus_visible(focus_ring)
        .child(windows_pill.then(|| {
            view()
                .absolute()
                .left(px(0.0))
                .w(px(3.0))
                .h(px(16.0))
                .rounded_full()
                .bg(tone(Role::Primary))
                .style_when(move || !is_selected(), |s| s.opacity(0.0))
                .moves_all(MotionDuration::Base, Ease::Move)
        }))
        .child(content)
        .child(separated.then(|| {
            view()
                .absolute()
                .bottom(px(0.0))
                .right(px(0.0))
                .left(move || px(text_x.get()))
                .h(px(1.0))
                .bg(tone(Role::Separator))
                .opacity(0.6)
                .accessibility_elements_hidden(true)
        }));
    if swipes { super::list::swipeable(row, swipe_leading, swipe_trailing) } else { row.into_element() }
}

/// The column before the avatar on Apple platforms: a blue dot, or for a mention an `@` on
/// orange. Elsewhere the mark sits at the row's end.
fn mark_column(mark: UnreadMark, reserve: bool, apple: bool) -> Option<AnyElement> {
    if !apple || !reserve {
        return None;
    }
    Some(
        view()
            .w(px(15.0))
            .items_center()
            .justify_center()
            .child(match mark {
                UnreadMark::None => None,
                UnreadMark::Unread => Some(dot().into_element()),
                UnreadMark::Mention => Some(mention().into_element()),
            })
            .into_element(),
    )
}

fn trailing_mark(mark: UnreadMark) -> AnyElement {
    match mark {
        UnreadMark::Mention => mention().into_element(),
        _ => view().pt(px(4.0)).child(dot()).into_element(),
    }
}

fn dot() -> View {
    view()
        .size(px(10.0))
        .rounded_full()
        .bg(tone(Role::Unread))
        .moves_all(MotionDuration::Fast, Ease::Enter)
        .label("Unread")
}

fn mention() -> View {
    view()
        .size(px(15.0))
        .rounded_full()
        .bg(tone(Role::Warning))
        .items_center()
        .justify_center()
        .text_color(tone(Role::PrimaryForeground))
        .label("Mentions you")
        .child(icon_points(Icon::At, 10.0, true))
}

/// A stand-in row in the real row's shape while the first lists load. `seed` varies the widths.
pub fn conversation_row_skeleton(seed: usize) -> impl IntoElement {
    let p = untracked(platform);
    let m = untracked(metrics);
    let name = [0.42, 0.55, 0.36, 0.48, 0.6][seed % 5];
    let line = [0.82, 0.68, 0.9, 0.74, 0.6][seed % 5];
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .min_h(px(m.conversation_row))
        .px(px(if p.is_mobile() { m.margin } else { 16.0 }))
        .accessibility_elements_hidden(true)
        .child(skeleton(SkeletonShape::Circle(m.avatar[1])))
        .child(
            view()
                .flex_1()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .gap_3()
                        .child(skeleton(SkeletonShape::Line(name)))
                        .child(view().flex_1())
                        .child(view().w(px(36.0)).child(skeleton(SkeletonShape::Line(1.0)))),
                )
                .child(skeleton(SkeletonShape::Line(line))),
        )
}

/// A row that isn't a conversation but sits among them: Archived, with its count as plain text.
pub fn list_link_row(
    glyph: Icon,
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    accessibility_value: impl Into<SharedString>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let p = untracked(platform);
    let m = untracked(metrics);
    let title: SharedString = title.into();
    let value: SharedString = accessibility_value.into();
    let label = SharedString::from(format!("{title}, {value}"));
    let press: Rc<dyn Fn()> = Rc::new(on_press);
    nsh_base::button()
        .accessibility_label(label)
        .on_press(move || press())
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .min_h(px(m.row + 8.0))
        .px(px(if p.is_mobile() { m.margin } else { 10.0 }))
        .when(!p.is_mobile(), |b| b.mx(px(6.0)).rounded(corner(RadiusRole::Row)))
        .moves_colors(MotionDuration::Instant, Ease::Move)
        .when(!p.is_mobile(), |b| b.hover(|s| s.bg(tone(Role::Hover))))
        .active(|s| s.bg(tone(Role::Pressed)))
        .focus_visible(focus_ring)
        .child(
            view()
                .w(px(if p.is_apple() { m.avatar[1] + 19.0 } else { m.avatar[1] }))
                .items_center()
                .text_color(tone(Role::MutedForeground))
                .child(icon(glyph, IconSize::Bar)),
        )
        .child(text(title).typeset_weight(TextRole::Body, FontWeight::SEMIBOLD).flex_1())
        .child(detail.map(|d| text(d).typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground))))
}
