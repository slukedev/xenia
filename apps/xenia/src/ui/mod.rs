//! Xenia's styled controls (`DESIGN.md`). Each wraps its `nsh_base` counterpart with the
//! dialect's look, states and motion; features compose screens from these and pass variants,
//! sizes and states, never colors or radii.

pub mod gallery;
pub mod icons;

mod account_badge;
mod avatar;
mod bars;
mod bubble;
mod button;
mod conversation_row;
mod emoji;
mod feedback;
mod field;
mod find;
mod form;
mod header_fields;
mod lifted;
mod list;
mod message_field;
mod overlays;
mod palette;
mod panes;
mod qr;
mod rail;
mod segmented;
mod select;
mod sidebar;
mod suggest;
mod switch;
mod toast;

pub use account_badge::badged_avatar;
pub use avatar::{
    AccountBadge, Avatar, AvatarKind, AvatarSize, BadgeTone, avatar, badge, count_badge, room_marker, unread_dot,
};
pub use bars::{
    STACK_BELOW, compact_for, is_compact, page_header, page_header_on, page_header_titled, tab_bar, toolbar,
    toolbar_cluster, toolbar_divider, top_of_window, window_title_bar, window_title_bar_on, window_title_bar_with,
};
pub use bubble::{Delivery, MessageBubble, RunPosition, bubble_fill, message_bubble, message_bubble_with};
pub use button::{Button, ButtonEvent, ButtonProps, ButtonVariant, button, icon_button};
pub use conversation_row::{
    ConversationRowData, PreviewLead, UnreadMark, conversation_row, conversation_row_skeleton, list_link_row,
};
pub use emoji::emoji_picker;
pub use feedback::{SkeletonShape, empty_state, progress_bar, skeleton, spinner};
pub use field::{FieldContent, SearchKeys, TextField, search_field, search_field_with, text_field};
pub use find::{choice_chip, result_row};
pub use form::{
    Footer, code_well, content_row, control_row, control_row_with, group, hero, hero_tile, row_icon, settings_page,
    status_line, swatch_picker, symbol_picker, value_row,
};
pub use header_fields::{bare_input, header_margin, header_row, token};
pub use icons::{Icon, IconSize, disclosure, icon, icon_filled, icon_points, icon_when};
pub use lifted::{Backdrop, lifted};
pub use list::{ListRow, RowTitle, SwipeAction, divider, grouped_background, list_row, row, section};
pub use message_field::message_input;
pub use overlays::{MenuEntry, confirm, context_menu, dialog_action, dialog_card, menu, popover, sheet};
pub use palette::{CommandEntry, CommandItem, command_palette, modal_page, palette_card};
pub use panes::{PaneItem, pane_switcher};
pub use qr::{QrMatrix, encode as encode_qr, qr_code};
pub use rail::{RailLead, rail_fab, rail_item};
pub use segmented::{SegmentStyle, segmented};
pub use select::select;
pub use sidebar::{
    ItemTint, category_button, filter_chip, marked_text, notice_banner, press_row, search_trigger, sidebar_heading,
    sidebar_item, tab_item, tab_item_counted,
};
pub use suggest::{Suggest, SuggestItem, SuggestLook, SuggestSection, suggest_field};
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
