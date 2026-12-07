//! Xenia's styled controls (`DESIGN.md`). Each wraps its `nsh_base` counterpart with the
//! dialect's look, states and motion; features compose screens from these and pass variants,
//! sizes and states, never colors or radii.

pub mod gallery;
pub mod icons;

mod avatar;
mod bars;
mod bubble;
mod button;
mod feedback;
mod field;
mod list;
mod overlays;
mod segmented;
mod select;
mod switch;
mod toast;

pub use avatar::{
    AccountBadge, Avatar, AvatarKind, AvatarSize, BadgeTone, avatar, badge, count_badge, room_marker, unread_dot,
};
pub use bars::{page_header, tab_bar, toolbar, toolbar_cluster, toolbar_divider, window_title_bar};
pub use bubble::{Delivery, MessageBubble, RunPosition, message_bubble};
pub use button::{Button, ButtonEvent, ButtonProps, ButtonVariant, button, icon_button};
pub use feedback::{SkeletonShape, empty_state, progress_bar, skeleton, spinner};
pub use field::{TextField, search_field, text_field};
pub use icons::{Icon, IconSize, disclosure, icon, icon_filled, icon_points, icon_when};
pub use list::{ListRow, SwipeAction, divider, grouped_background, list_row, row, section};
pub use overlays::{MenuEntry, confirm, context_menu, dialog_action, dialog_card, menu, popover, sheet};
pub use segmented::{SegmentStyle, segmented};
pub use select::select;
pub use switch::switch;
pub use toast::{ToastMessage, Toaster, show_toast, toaster};

use nsh_core::element::StyleRefinement;
use nsh_core::prelude::*;

use crate::theme::{Platform, Role, metrics, platform, tone};

/// A control's size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum Size {
    Small,
    #[default]
    Regular,
    Large,
}

impl Size {
    fn index(self) -> usize {
        match self {
            Size::Small => 0,
            Size::Regular => 1,
            Size::Large => 2,
        }
    }
}

/// The keyboard focus ring of the dialect: outside the control, in `focus-outer`; Windows adds
/// its inner ring. Shown for keyboard focus only.
pub(crate) fn focus_ring(s: StyleRefinement) -> StyleRefinement {
    let windows = untracked(platform) == Platform::Windows;
    let (width, gap) = untracked(metrics).focus;
    let s = s.outline(px(width)).outline_color(tone(Role::FocusOuter)).outline_offset(px(gap));
    if windows { s.ring(px(1.0)).ring_color(tone(Role::FocusInner)) } else { s }
}

/// Grows a small control's press target to the dialect's minimum without changing its look.
pub(crate) fn target_slop(points: f32) -> EdgeInsets {
    let min = untracked(metrics).min_target;
    EdgeInsets::all(px(((min - points) / 2.0).max(0.0)))
}

/// `when` for style closures, which do not get `FluentBuilder`.
pub(crate) trait StyleIf: Sized {
    fn style_if(self, cond: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if cond { f(self) } else { self }
    }
}

impl StyleIf for StyleRefinement {}
