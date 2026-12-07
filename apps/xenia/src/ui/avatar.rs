//! Avatars and badges: people are circles, rooms rounded squares; the account badge marks
//! which account a conversation belongs to.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use super::{Icon, icon_points};
use crate::theme::{
    Ease, MotionDuration, Moves, Role, TextRole, Typeset, color, enter_motion, metrics, motion_tokens, person_color,
    tone,
};

/// What an avatar stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AvatarKind {
    /// A person: a circle, initials on Messages gray unless colored.
    #[default]
    Person,
    /// A room: a rounded square (a quarter of the side) in the room's color.
    Room,
}

/// Where an avatar sits, which sets its size in the dialect.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum AvatarSize {
    /// Beside the last bubble of a run.
    Message,
    /// In a conversation row.
    #[default]
    Row,
    /// In a header.
    Header,
    /// An exact size in points.
    Points(f32),
}

impl AvatarSize {
    fn points(self) -> f32 {
        let m = untracked(metrics);
        match self {
            AvatarSize::Message => m.avatar[0],
            AvatarSize::Row => m.avatar[1],
            AvatarSize::Header => m.avatar[2],
            AvatarSize::Points(p) => p,
        }
    }
}

/// The account mark on an avatar: the account's symbol on its color.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccountBadge {
    pub icon: Icon,
    /// The account's color index (`theme::person_color`).
    pub color: usize,
}

/// Gets the avatar's side in points and gives back its picture as it loads.
type PictureLoader = Box<dyn FnOnce(f32) -> Signal<Option<ImageSrc>>>;

/// An avatar builder.
pub struct Avatar {
    name: SharedString,
    kind: AvatarKind,
    size: AvatarSize,
    src: Option<ImageSrc>,
    color: Option<usize>,
    badge: Option<AccountBadge>,
    load: Option<PictureLoader>,
}

/// The avatar of `name` (its initials show until a picture loads, or without one).
pub fn avatar(name: impl Into<SharedString>) -> Avatar {
    Avatar {
        name: name.into(),
        kind: AvatarKind::Person,
        size: AvatarSize::Row,
        src: None,
        color: None,
        badge: None,
        load: None,
    }
}

impl Avatar {
    pub fn kind(mut self, kind: AvatarKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn size(mut self, size: AvatarSize) -> Self {
        self.size = size;
        self
    }

    /// The picture.
    pub fn src(mut self, src: ImageSrc) -> Self {
        self.src = Some(src);
        self
    }

    /// Fills the initials with person or account color `index` instead of gray (rooms always
    /// take a color).
    pub fn color(mut self, index: usize) -> Self {
        self.color = Some(index);
        self
    }

    /// Marks the avatar with an account (shown when several accounts are signed in).
    pub fn badge(mut self, badge: Option<AccountBadge>) -> Self {
        self.badge = badge;
        self
    }

    /// A picture that loads: `load` gets the avatar's side in points when it is built and gives
    /// back the picture as it comes. One there from the start shows at once; one that arrives
    /// later fades in over the initials. Screens pass a source (`Avatar::source` in `engine`).
    pub fn load_picture(mut self, load: impl FnOnce(f32) -> Signal<Option<ImageSrc>> + 'static) -> Self {
        self.load = Some(Box::new(load));
        self
    }
}

impl IntoElement for Avatar {
    fn into_element(self) -> AnyElement {
        let side = self.size.points();
        let room = self.kind == AvatarKind::Room;
        let radius = if room { side * 0.25 } else { side / 2.0 };
        let colored = self.color.or(room.then_some(crate::theme::person_index(&self.name)));
        let initials_size = side * if room { 0.38 } else { 0.4 };
        let label = self.name.clone();
        let loaded = self.load.map(|load| loaded_picture(load(side), radius));
        nsh_base::avatar()
            .name(self.name)
            .src(self.src)
            .accessibility_label(label)
            .fallback_delay(120.0)
            .relative()
            .size(px(side))
            .flex_shrink_0()
            .image_style(move |s| {
                s.size_full()
                    .rounded(px(radius))
                    .transition_opacity()
                    .duration(crate::theme::transition_ms(MotionDuration::Base))
            })
            .fallback_style(move |s| {
                let s = s
                    .size_full()
                    .rounded(px(radius))
                    .items_center()
                    .justify_center()
                    .text_color(tone(Role::PrimaryForeground))
                    .text_size(px(initials_size))
                    .font_weight(FontWeight::SEMIBOLD);
                match colored {
                    Some(index) => s.bg(move || person_color(index)),
                    None => s
                        .bg_linear_to_b()
                        .gradient_from(tone(Role::MonogramTop))
                        .gradient_to(tone(Role::MonogramBottom)),
                }
            })
            .child(loaded)
            .child(self.badge.map(|b| account_badge(b, side)))
            .into_element()
    }
}

/// A loaded picture over the initials, which stay under it: it cross-fades in on the base
/// duration when it arrives, and shows at once when it was there already (in memory).
fn loaded_picture(picture: Signal<Option<ImageSrc>>, radius: f32) -> impl IntoElement {
    let instant = picture.with_untracked(Option::is_some);
    when(
        move || picture.with(Option::is_some),
        move || {
            let fade = motion().entering(enter_motion(MotionDuration::Base, 0.0, false));
            image(move || picture.get().unwrap_or_else(|| ImageSrc::rgba(1, 1, [0, 0, 0, 0])))
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .size_full()
                .rounded(px(radius))
                .accessibility_elements_hidden(true)
                .when(!instant, |i| i.bind_motion(&fade))
        },
    )
}

/// The account badge at an avatar's bottom end: 36 % of the avatar, the account's symbol at
/// half its size, ringed in the background so it reads over any picture.
fn account_badge(badge: AccountBadge, avatar_side: f32) -> impl IntoElement {
    let side = (avatar_side * 0.36).max(12.0);
    let ring = (side * 0.1).max(1.5);
    view()
        .absolute()
        .right(px(-ring))
        .bottom(px(-ring))
        .size(px(side + ring * 2.0))
        .rounded_full()
        .border(px(ring))
        .border_color(tone(Role::Background))
        .bg(move || person_color(badge.color))
        .items_center()
        .justify_center()
        .text_color(tone(Role::PrimaryForeground))
        .child(icon_points(badge.icon, side * 0.5, true))
}

/// The mark beside a room's name: `#`, or a globe for public rooms.
pub fn room_marker(public: bool) -> impl IntoElement {
    view().text_color(tone(Role::MutedForeground)).child(icon_points(
        if public { Icon::Globe } else { Icon::Hash },
        14.0,
        false,
    ))
}

/// How a label badge reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BadgeTone {
    #[default]
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

impl BadgeTone {
    fn colors(self) -> (Role, Role) {
        match self {
            BadgeTone::Neutral => (Role::Muted, Role::MutedForeground),
            BadgeTone::Accent => (Role::Primary, Role::PrimaryForeground),
            BadgeTone::Success => (Role::Success, Role::PrimaryForeground),
            BadgeTone::Warning => (Role::Warning, Role::PrimaryForeground),
            BadgeTone::Danger => (Role::Destructive, Role::DestructiveForeground),
        }
    }
}

/// A short label chip: Admin, Verified, Muted.
pub fn badge(label: impl Into<SharedString>, tone_: BadgeTone) -> impl IntoElement {
    let (fill, ink) = tone_.colors();
    view()
        .flex_row()
        .items_center()
        .px_2()
        .py(px(2.0))
        .rounded_full()
        .bg(tone(fill))
        .child(text(label.into()).typeset_weight(TextRole::Caption, FontWeight::SEMIBOLD).text_color(tone(ink)))
}

/// The unread count: a pill in the unread color that pops when the count grows. Zero shows
/// nothing; above 99 shows "99+".
pub fn count_badge(count: impl Fn() -> u32 + Clone + 'static, muted: bool) -> impl IntoElement {
    let shown = count.clone();
    when(
        move || shown() > 0,
        move || {
            let count = count.clone();
            let pop = motion();
            let last = stored(untracked(&count));
            let value = count.clone();
            effect(move || {
                let now = value();
                let before = last.replace(now);
                if now > before
                    && !untracked(reduce_motion)
                    && let Some(spring) = untracked(motion_tokens).playful_spring()
                {
                    pop.play(
                        MotionSpec::new(KeyframeTiming::new(240.0))
                            .values(MotionChannel::Scale, [1.0, 1.15, 1.0])
                            .spring(spring),
                    );
                }
            });
            let label = count.clone();
            view()
                .bind_motion(&pop)
                .min_w(px(20.0))
                .h(px(20.0))
                .px(px(6.0))
                .rounded_full()
                .items_center()
                .justify_center()
                .bg(move || if muted { color(Role::MutedForeground) } else { color(Role::Unread) })
                .label(move || format!("{} unread", label()))
                .child(
                    text(move || {
                        let n = count();
                        if n > 99 { "99+".to_owned() } else { n.to_string() }
                    })
                    .typeset_weight(TextRole::Caption, FontWeight::SEMIBOLD)
                    .tabular_nums()
                    .text_color(tone(Role::PrimaryForeground)),
                )
        },
    )
}

/// The unread dot, fading in when a conversation becomes unread.
pub fn unread_dot(unread: impl Fn() -> bool + Clone + 'static) -> impl IntoElement {
    let shown = unread.clone();
    view()
        .size(px(10.0))
        .rounded_full()
        .bg(tone(Role::Unread))
        .moves_all(MotionDuration::Fast, Ease::Enter)
        .style_when(move || !shown(), |s| s.opacity(0.0).scale(0.5))
        .label("Unread")
        .accessibility_elements_hidden(move || !unread())
}
