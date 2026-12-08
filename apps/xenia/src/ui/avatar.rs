//! Avatars and badges: people are circles, rooms rounded squares; the account badge marks
//! which account a conversation belongs to.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use super::account_badge::badge_mark;
use super::{Icon, icon_points};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, Role, TextRole, Typeset, color, enter_motion, metrics, motion_tokens,
    person_color, platform, readable_ink, tone,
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
    pub(crate) fn points(self) -> f32 {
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
    surface: Role,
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
        surface: Role::Background,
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

    /// The color of what the avatar sits on, which the badge's ring cuts out in: a list row's
    /// background by default, `Role::Card` in a grouped list.
    pub fn badge_surface(mut self, surface: Role) -> Self {
        self.surface = surface;
        self
    }

    pub(crate) fn surface(&self) -> Role {
        self.surface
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
        let letters = initials(&self.name);
        let surface = self.surface;
        let loaded = self.load.map(|load| loaded_picture(load(side), radius));
        nsh_base::avatar()
            .name(self.name)
            .src(self.src)
            .accessibility_label(label)
            .fallback_delay(120.0)
            .fallback(text(letters).number_of_lines(1))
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
                    .text_color(move || initials_ink(colored.is_some()))
                    .text_size(px(initials_size))
                    .font_weight(FontWeight::SEMIBOLD);
                match colored {
                    Some(index) => s.bg(move || avatar_fill(index)),
                    None => s
                        .bg_linear_to_b()
                        .gradient_from(tone(Role::MonogramTop))
                        .gradient_to(tone(Role::MonogramBottom)),
                }
            })
            .child(loaded)
            .child(self.badge.map(|b| badge_mark(b, side, surface)))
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

/// Person color `index` as an avatar's fill. Apple's and Android's own avatars take the
/// appearance's tone of a color; GNOME's (libadwaita's `AdwAvatar`) and Fluent's colorful
/// avatars keep their saturated fill in dark, where their palettes' person colors turn pastel
/// for text.
fn avatar_fill(index: usize) -> AdaptiveColor {
    let c = person_color(index);
    match platform() {
        Platform::Gnome | Platform::Windows => AdaptiveColor { light: c.light, dark: c.light },
        _ => c,
    }
}

/// White initials, as every platform draws them on a fill, except Material's tonal avatars in
/// dark, whose light fills take the dark ink of the accent.
fn initials_ink(colored: bool) -> AdaptiveColor {
    if colored && platform() == Platform::Android { color(Role::PrimaryForeground) } else { readable_ink() }
}

/// An avatar's initials: the first grapheme of a one-word name ("Mom" is "M"), else of its first
/// and last words ("Theo Lindqvist" is "TL"), skipping suffixes ("III") and a Matrix ID's "@"
/// and server.
pub fn initials(name: &str) -> String {
    const SUFFIXES: [&str; 9] = ["jr", "sr", "ii", "iii", "iv", "v", "phd", "md", "esq"];
    let trimmed = name.trim().trim_start_matches(['@', '#', '!']);
    let plain = trimmed.split(':').next().unwrap_or(trimmed);
    let words: Vec<&str> = plain
        .split(|c: char| c.is_whitespace() || c == '.' || c == '_')
        .filter(|w| !w.is_empty() && !SUFFIXES.contains(&w.trim_end_matches('.').to_lowercase().as_str()))
        .collect();
    let picked: String = match words.as_slice() {
        [] => String::new(),
        [one] => lead(one).to_owned(),
        [first, .., last] => format!("{}{}", lead(first), lead(last)),
    };
    picked.to_uppercase()
}

/// A word's first grapheme, from its first letter or digit when it has one.
fn lead(word: &str) -> &str {
    let start = word.char_indices().find(|(_, c)| c.is_alphanumeric()).map_or(0, |(i, _)| i);
    let rest = &word[start..];
    let mut chars = rest.char_indices();
    let Some((_, first)) = chars.next() else { return rest };
    let mut end = first.len_utf8();
    let mut joined = false;
    let mut flags = u32::from(is_regional(first));
    for (i, c) in chars {
        let extends = is_extending(c) || joined || (is_regional(c) && flags == 1);
        if !extends {
            break;
        }
        flags += u32::from(is_regional(c));
        joined = c == '\u{200D}';
        end = i + c.len_utf8();
    }
    &rest[..end]
}

/// Marks, variation selectors, skin tones, tags and the joiner: parts of the grapheme before them.
fn is_extending(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A | 0x064B..=0x065F
        | 0x0900..=0x0903 | 0x093A..=0x094F | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x200C..=0x200D | 0x20D0..=0x20FF
        | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F | 0xE0100..=0xE01EF)
}

fn is_regional(c: char) -> bool {
    matches!(c as u32, 0x1F1E6..=0x1F1FF)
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

#[cfg(test)]
mod tests {
    use super::initials;

    #[test]
    fn one_word_names_get_one_initial() {
        assert_eq!(initials("Mom"), "M");
        assert_eq!(initials("Family"), "F");
        assert_eq!(initials("@maya:localhost"), "M");
        assert_eq!(initials("theo@localhost"), "T");
        assert_eq!(initials("王小明"), "王");
    }

    #[test]
    fn several_words_get_the_first_and_last() {
        assert_eq!(initials("Theo Lindqvist"), "TL");
        assert_eq!(initials("Christopher Montgomery-Wellington III"), "CM");
        assert_eq!(initials("Launch Planning Team"), "LT");
        assert_eq!(initials("  ada   lovelace "), "AL");
    }

    #[test]
    fn an_initial_is_a_whole_grapheme() {
        assert_eq!(initials("E\u{301}mile Zola"), "E\u{301}Z");
        assert_eq!(initials("\u{1F469}\u{200D}\u{1F4BB} Crew"), "\u{1F469}\u{200D}\u{1F4BB}C");
        assert_eq!(initials("\u{1F1F8}\u{1F1EA}"), "\u{1F1F8}\u{1F1EA}");
        assert_eq!(initials("\u{1F44B}\u{1F3FD}"), "\u{1F44B}\u{1F3FD}");
        assert_eq!(initials(""), "");
    }
}
