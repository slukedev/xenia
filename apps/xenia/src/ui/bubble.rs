//! Message bubbles in each dialect's shape: Apple's tail on the last of a run, Material's and
//! Adwaita's tightened inner corners, Fluent's small radii.

use std::cell::OnceCell;
use std::rc::Rc;

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use super::Icon;
use crate::theme::{
    MotionDuration, Platform, RadiusRole, Role, TextRole, Typeset, color, contrast, enter_motion, metrics,
    motion_tokens, person_color, platform, radius, readable_fill, tone,
};

/// Where a bubble sits in a run of messages from one sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RunPosition {
    #[default]
    Single,
    First,
    Middle,
    Last,
}

impl RunPosition {
    fn starts(self) -> bool {
        matches!(self, RunPosition::Single | RunPosition::First)
    }

    fn ends(self) -> bool {
        matches!(self, RunPosition::Single | RunPosition::Last)
    }
}

/// Where my message is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Delivery {
    Sending,
    Sent,
    Read,
    Failed,
}

impl Delivery {
    fn icon(self) -> Icon {
        match self {
            Delivery::Sending => Icon::Clock,
            Delivery::Sent => Icon::Check,
            Delivery::Read => Icon::CheckDouble,
            Delivery::Failed => Icon::WarningCircle,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Delivery::Sending => "Sending",
            Delivery::Sent => "Sent",
            Delivery::Read => "Read",
            Delivery::Failed => "Not sent",
        }
    }
}

/// A message bubble builder.
pub struct MessageBubble {
    text: SharedString,
    mine: bool,
    position: RunPosition,
    tint: Option<usize>,
    sender: Option<(SharedString, usize)>,
    time: Option<SharedString>,
    delivery: Option<Delivery>,
    avatar: Option<AnyElement>,
    avatar_column: bool,
    arriving: bool,
    on_retry: Option<Rc<dyn Fn()>>,
    content: Option<AnyElement>,
    spoken: Option<SharedString>,
    bare: bool,
    quote: Option<AnyElement>,
    attached: Option<AnyElement>,
    footer: Option<AnyElement>,
    highlighted: bool,
    edited: bool,
}

/// A bubble holding `text`, mine or someone else's.
pub fn message_bubble(text: impl Into<SharedString>, mine: bool) -> MessageBubble {
    MessageBubble {
        text: text.into(),
        mine,
        position: RunPosition::Single,
        tint: None,
        sender: None,
        time: None,
        delivery: None,
        avatar: None,
        avatar_column: false,
        arriving: false,
        on_retry: None,
        content: None,
        spoken: None,
        bare: false,
        quote: None,
        attached: None,
        footer: None,
        highlighted: false,
        edited: false,
    }
}

/// A bubble holding `content` (rich text, media), read to screen readers as `spoken`.
pub fn message_bubble_with(content: impl IntoElement, spoken: impl Into<SharedString>, mine: bool) -> MessageBubble {
    let mut bubble = message_bubble(SharedString::default(), mine);
    bubble.content = Some(content.into_element());
    bubble.spoken = Some(spoken.into());
    bubble
}

impl MessageBubble {
    pub fn position(mut self, position: RunPosition) -> Self {
        self.position = position;
        self
    }

    /// My bubbles in an account or chosen color (`theme::person_color`) instead of the accent.
    pub fn tint(mut self, index: Option<usize>) -> Self {
        self.tint = index;
        self
    }

    /// The sender's name and color, shown above the first bubble of a run in groups.
    pub fn sender(mut self, name: impl Into<SharedString>, color: usize) -> Self {
        self.sender = Some((name.into(), color));
        self
    }

    /// The time, shown under the last bubble of a run.
    pub fn time(mut self, time: impl Into<SharedString>) -> Self {
        self.time = Some(time.into());
        self
    }

    pub fn delivery(mut self, delivery: Delivery) -> Self {
        self.delivery = Some(delivery);
        self
    }

    /// The sender's avatar beside the last bubble of a run; `column` keeps the space on the
    /// others so a run lines up.
    pub fn avatar(mut self, avatar: Option<AnyElement>, column: bool) -> Self {
        self.avatar = avatar;
        self.avatar_column = column;
        self
    }

    /// The message just arrived: it rises in. History that scrolls into view does not.
    pub fn arriving(mut self, arriving: bool) -> Self {
        self.arriving = arriving;
        self
    }

    /// No fill or padding: a photo, a sticker or a few emoji stand on their own.
    pub fn bare(mut self, bare: bool) -> Self {
        self.bare = bare;
        self
    }

    /// The quoted message this one replies to, at the top inside the bubble.
    pub fn quote(mut self, quote: Option<AnyElement>) -> Self {
        self.quote = quote;
        self
    }

    /// Attached under the bubble, overlapping its edge: reactions.
    pub fn attached(mut self, attached: Option<AnyElement>) -> Self {
        self.attached = attached;
        self
    }

    /// Under the time: who read it, a thread's replies.
    pub fn footer(mut self, footer: Option<AnyElement>) -> Self {
        self.footer = footer;
        self
    }

    /// The message a jump landed on: its row is washed briefly.
    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    /// Says "Edited" beside the time.
    pub fn edited(mut self, edited: bool) -> Self {
        self.edited = edited;
        self
    }

    /// Offers Retry on a message that failed.
    pub fn on_retry(mut self, retry: impl Fn() + 'static) -> Self {
        self.on_retry = Some(Rc::new(retry));
        self
    }
}

/// The fill of my bubbles: the tint, darkened until white text reaches 4.5:1 (7:1 with
/// Increase Contrast).
fn mine_fill(tint: Option<usize>) -> AdaptiveColor {
    let base = match tint {
        Some(i) => person_color(i),
        None => color(Role::BubbleOut),
    };
    let target = if contrast() { 7.0 } else { 4.5 };
    AdaptiveColor { light: readable_fill(base.light, target), dark: readable_fill(base.dark, target) }
}

/// Corner radii (top start, top end, bottom end, bottom start) of a bubble.
fn corners(p: Platform, mine: bool, position: RunPosition) -> [f32; 4] {
    let r = untracked(|| radius_points(RadiusRole::Bubble));
    let j = untracked(|| radius_points(RadiusRole::BubbleJoined));
    if p.is_apple() {
        // Apple keeps the shape and draws a tail on the last of a run.
        let tail = if position.ends() { 4.0 } else { r };
        return if mine { [r, r, tail, r] } else { [r, r, r, tail] };
    }
    // The sender's side tightens where bubbles join.
    let top = if position.starts() { r } else { j };
    let bottom = if position.ends() { r } else { j };
    if mine { [r, top, bottom, r] } else { [top, r, r, bottom] }
}

fn radius_points(role: RadiusRole) -> f32 {
    match radius(role) {
        Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Points(p))) => p.0,
        _ => 16.0,
    }
}

const TAIL_MINE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 17" fill="currentColor"><path d="M0 0v12c0 2.8 2.2 5 5 5h7c-3.1-1-5.6-4.2-5.6-8V0z"/></svg>"#;
const TAIL_THEIRS: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 17" fill="currentColor"><path d="M12 0v12c0 2.8-2.2 5-5 5H0c3.1-1 5.6-4.2 5.6-8V0z"/></svg>"#;

thread_local! {
    static TAILS: OnceCell<(ImageSrc, ImageSrc)> = const { OnceCell::new() };
}

fn tail(mine: bool) -> ImageSrc {
    TAILS.with(|t| {
        let (m, o) = t.get_or_init(|| (ImageSrc::svg_markup(TAIL_MINE), ImageSrc::svg_markup(TAIL_THEIRS)));
        if mine { m.clone() } else { o.clone() }
    })
}

impl IntoElement for MessageBubble {
    fn into_element(self) -> AnyElement {
        let p = untracked(platform);
        let m = untracked(metrics);
        let mine = self.mine;
        let tint = self.tint;
        let position = self.position;
        let [ts, te, be, bs] = corners(p, mine, position);
        let fill = move || {
            if mine { mine_fill(tint) } else { color(Role::BubbleIn) }
        };
        let ink = move || {
            if mine { color(Role::PrimaryForeground) } else { color(Role::BubbleInForeground) }
        };
        let gap = if position.starts() { m.bubble_gap.1 } else { m.bubble_gap.0 };
        let apple_tail = p.is_apple() && position.ends();
        let arrive = self.arriving.then(|| {
            let t = untracked(motion_tokens);
            motion().entering(enter_motion(MotionDuration::Slow, t.distance(1), mine))
        });
        let spoken = if let Some(spoken) = self.spoken.clone() {
            let mut s = spoken.to_string();
            if let Some(d) = self.delivery.filter(|_| mine) {
                s.push_str(", ");
                s.push_str(d.label());
            }
            s
        } else {
            let mut s = String::new();
            if let Some((name, _)) = &self.sender {
                s.push_str(name);
                s.push_str(": ");
            }
            s.push_str(&self.text);
            if let Some(time) = &self.time {
                s.push_str(", ");
                s.push_str(time);
            }
            if let Some(d) = self.delivery {
                s.push_str(", ");
                s.push_str(d.label());
            }
            s
        };
        let sender = (!mine && position.starts()).then_some(self.sender.clone()).flatten().map(|(name, index)| {
            text(name)
                .typeset_weight(TextRole::Footnote, FontWeight::SEMIBOLD)
                .text_color(move || match platform() {
                    Platform::Android | Platform::Gnome => person_color(index),
                    _ => color(Role::MutedForeground),
                })
                .px_3()
                .pb(px(2.0))
        });
        let bare = self.bare;
        let body = match self.content {
            Some(content) => content,
            None => text(self.text).typeset(TextRole::Body).select_text().into_element(),
        };
        let bubble = view()
            .relative()
            .when(!bare, |v| {
                v.px(px(if p == Platform::MacOs { 10.0 } else { 12.0 })).py(px(if p == Platform::MacOs {
                    5.0
                } else {
                    7.0
                }))
            })
            .when(bare, |v| v.overflow_hidden())
            .rounded_ss(px(ts))
            .rounded_se(px(te))
            .rounded_ee(px(be))
            .rounded_es(px(bs))
            .when(!bare, |v| v.bg(fill))
            .text_color(ink)
            .when(p == Platform::Windows && !mine && !bare, |v| v.border_1().border_color(tone(Role::Border)))
            .child(self.quote)
            .child(body)
            .child((apple_tail && !bare).then(|| {
                let side = 12.0;
                let base = view()
                    .absolute()
                    .bottom(px(0.0))
                    .w(px(side))
                    .h(px(17.0))
                    .text_color(fill)
                    .accessibility_elements_hidden(true)
                    .child(svg(tail(mine)).size_full());
                if mine { base.right(px(-5.0)) } else { base.left(px(-5.0)) }
            }));
        let meta = position.ends().then(|| {
            let failed = self.delivery == Some(Delivery::Failed);
            let retry = self.on_retry.clone();
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .pt(px(2.0))
                .when(mine, |v| v.justify_end())
                .text_color(move || if failed { color(Role::Destructive) } else { color(Role::MutedForeground) })
                .accessibility_elements_hidden(!failed)
                .child(self.edited.then(|| text("Edited").typeset(TextRole::Caption)))
                .child(self.time.clone().map(|t| text(t).typeset(TextRole::Caption).tabular_nums()))
                .child(self.delivery.filter(|_| mine).map(|d| super::icons::icon_points(d.icon(), 14.0, false)))
                .child(retry.filter(|_| failed).map(|run| {
                    super::button()
                        .label("Retry")
                        .icon(Icon::Retry)
                        .variant(super::ButtonVariant::Plain)
                        .control_size(super::Size::Small)
                        .on_press(move || run())
                }))
        });
        let column = view()
            .max_w(relative(m.bubble_width))
            .when(mine, |v| v.items_end())
            .when(!mine, |v| v.items_start())
            .child(sender)
            .child(bubble)
            .child(self.attached)
            .child(meta)
            .child(self.footer);
        let avatar_side = m.avatar[0];
        let avatar_slot = (!mine && self.avatar_column).then(|| {
            view().w(px(avatar_side)).flex_shrink_0().justify_end().child(if position.ends() {
                self.avatar
            } else {
                None
            })
        });
        view()
            .flex_row()
            .items_end()
            .gap_2()
            .w_full()
            .pt(px(gap))
            .px(px(m.margin))
            .when(mine, |v| v.justify_end())
            .when(self.highlighted, |v| v.bg(tone(Role::Selection)))
            .accessible(true)
            .label(spoken)
            .when_some(arrive, |v, motion| v.bind_motion(&motion))
            .child(avatar_slot)
            .child(column)
            .into_element()
    }
}
