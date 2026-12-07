//! What can be done to a conversation from outside it. The context menu, the swipe actions and
//! the menu bar all call these, so every door does the same thing. Each shows its result at once
//! (the store's pending change) and puts it back if the server says no.

use xenia_core::{AccountCapabilities, ConversationRef, ConversationSummary, NotificationMode};

use crate::engine::{AppStore, ShownConversation};
use crate::shell::Nav;
use crate::theme::Role;
use crate::ui::{Icon, MenuEntry, SwipeAction, confirm, show_toast};

/// The account abilities the actions depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Abilities {
    pub marked_unread: bool,
    pub pins: bool,
    pub archive: bool,
    pub notification_modes: bool,
}

impl From<&AccountCapabilities> for Abilities {
    fn from(c: &AccountCapabilities) -> Self {
        Abilities {
            marked_unread: c.marked_unread,
            pins: c.pins,
            archive: c.archive,
            notification_modes: c.notification_modes,
        }
    }
}

/// A conversation as the actions see it.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub summary: ConversationSummary,
    pub shown: ShownConversation,
    pub can: Abilities,
}

impl Target {
    pub fn of(store: AppStore, summary: ConversationSummary) -> Self {
        let shown = store.shown(&summary);
        let can = store.account(&summary.account_id).map(|a| Abilities::from(&a.capabilities)).unwrap_or_default();
        Target { summary, shown, can }
    }

    pub fn reference(&self) -> ConversationRef {
        reference(&self.summary)
    }
}

pub fn reference(summary: &ConversationSummary) -> ConversationRef {
    ConversationRef { account_id: summary.account_id.clone(), id: summary.id.clone() }
}

impl Target {
    fn can_toggle_read(&self) -> bool {
        self.shown.is_unread || self.can.marked_unread
    }

    fn can_pin(&self) -> bool {
        !self.summary.is_archived && self.can.pins
    }
}

pub fn toggle_read(store: AppStore, t: &Target) {
    if t.can_toggle_read() {
        store.set_unread(t.reference(), !t.shown.is_unread);
    }
}

pub fn toggle_pinned(store: AppStore, t: &Target) {
    store.set_pinned(t.reference(), !t.shown.is_pinned);
}

pub fn toggle_archived(store: AppStore, t: &Target) {
    let archiving = !t.summary.is_archived;
    store.set_archived(t.reference(), archiving);
    if archiving {
        let undo = t.reference();
        let action: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || store.set_archived(undo.clone(), false));
        show_toast("Archived", Some(Icon::Archive), Some(("Undo".into(), action)));
    }
}

pub fn toggle_muted(store: AppStore, t: &Target) {
    let mode = if t.shown.is_muted { NotificationMode::AllMessages } else { NotificationMode::Mute };
    store.set_notification_mode(t.reference(), mode);
}

/// The mode the conversation notifies with now, what's been chosen since included.
pub fn notification_mode(store: AppStore, t: &Target) -> NotificationMode {
    match store.pending(&t.reference()).and_then(|p| p.is_muted) {
        Some(true) => NotificationMode::Mute,
        Some(false) => NotificationMode::AllMessages,
        None => effective_mode(&t.summary),
    }
}

/// The core's rule (`xenia_core::effective_notification_mode`, which the crate doesn't export to
/// Rust): the room's own choice, else direct chats notify for everything and groups for mentions.
/// Groups set to notify for everything in Settings aren't readable from the store yet.
fn effective_mode(summary: &ConversationSummary) -> NotificationMode {
    if summary.has_own_notification_mode {
        summary.notification_mode
    } else if summary.is_direct {
        NotificationMode::AllMessages
    } else {
        NotificationMode::MentionsOnly
    }
}

/// Asks, then leaves (or deletes the chat); screens showing it go back first.
pub fn confirm_leave(store: AppStore, nav: Nav, t: &Target) {
    let room = t.summary.clone();
    let target = t.reference();
    let (title, message, action) = if room.is_dm {
        (
            format!("Delete Chat with {}?", room.name),
            format!(
                "You\u{2019}ll leave the chat and it disappears from your list. {} keeps the messages sent so far.",
                room.name
            ),
            "Delete Chat",
        )
    } else {
        (
            format!("Leave \u{201c}{}\u{201d}?", room.name),
            "You won\u{2019}t get new messages from it. To come back, you\u{2019}ll need an invitation unless it\u{2019}s public."
                .to_owned(),
            "Leave",
        )
    };
    nav.spawn(async move {
        if confirm(title, message, action).await {
            nav.forget(&target);
            store.leave(target);
        }
    });
}

pub fn answer_invite(store: AppStore, nav: Nav, t: &Target, accept: bool) {
    let target = t.reference();
    let reply = store.call_for(target.account_id.clone(), move |m| async move {
        if accept { m.accept_invite(target).await } else { m.decline_invite(target).await }
    });
    nav.spawn(async move {
        if let Err(error) = reply.await {
            store.present(error);
        }
    });
}

/// The context menu (right click, long press).
pub fn menu(store: AppStore, nav: Nav, t: &Target) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if t.summary.is_invite {
        let (a, d) = (t.clone(), t.clone());
        entries
            .push(MenuEntry::item(Some(Icon::Check), "Accept Invitation", move || answer_invite(store, nav, &a, true)));
        entries.push(MenuEntry::destructive(Some(Icon::Close), "Decline Invitation", move || {
            answer_invite(store, nav, &d, false)
        }));
        return entries;
    }
    if t.can_toggle_read() {
        let target = t.clone();
        let (label, glyph) =
            if t.shown.is_unread { ("Mark as Read", Icon::CheckCircle) } else { ("Mark as Unread", Icon::Chat) };
        entries.push(MenuEntry::item(Some(glyph), label, move || toggle_read(store, &target)));
    }
    if t.can_pin() {
        let target = t.clone();
        let (label, glyph) = if t.shown.is_pinned { ("Unpin", Icon::Unpin) } else { ("Pin", Icon::Pin) };
        entries.push(MenuEntry::item(Some(glyph), label, move || toggle_pinned(store, &target)));
    }
    if t.can.archive {
        let target = t.clone();
        let label = if t.summary.is_archived { "Unarchive" } else { "Archive" };
        entries.push(MenuEntry::item(Some(Icon::Archive), label, move || toggle_archived(store, &target)));
    }
    if t.can.notification_modes {
        let current = notification_mode(store, t);
        let modes = [
            (NotificationMode::AllMessages, "All Messages"),
            (NotificationMode::MentionsOnly, "Mentions Only"),
            (NotificationMode::Mute, "Mute"),
        ];
        let inner = modes
            .into_iter()
            .map(|(mode, label)| {
                let target = t.reference();
                MenuEntry::Check {
                    label: label.into(),
                    checked: std::rc::Rc::new(move || current == mode),
                    toggle: std::rc::Rc::new(move || store.set_notification_mode(target.clone(), mode)),
                }
            })
            .collect();
        let glyph = if t.shown.is_muted { Icon::Mute } else { Icon::Bell };
        entries.push(MenuEntry::Submenu { icon: Some(glyph), label: "Notifications".into(), entries: inner });
    }
    entries.push(MenuEntry::Separator);
    let target = t.clone();
    let label = if t.summary.is_dm { "Delete Chat\u{2026}" } else { "Leave\u{2026}" };
    entries.push(MenuEntry::destructive(Some(Icon::SignOut), label, move || confirm_leave(store, nav, &target)));
    entries
}

/// Swipe actions on phones: read and pin from the leading edge; leave, archive and mute from the
/// trailing one, as the SwiftUI list.
pub fn swipes(store: AppStore, nav: Nav, t: &Target) -> (Vec<SwipeAction>, Vec<SwipeAction>) {
    if t.summary.is_invite {
        return (Vec::new(), Vec::new());
    }
    let mut leading = Vec::new();
    if t.can_toggle_read() {
        let target = t.clone();
        let (glyph, label) = if t.shown.is_unread { (Icon::CheckCircle, "Read") } else { (Icon::Chat, "Unread") };
        leading.push(SwipeAction::new(glyph, label, Role::Primary, move || toggle_read(store, &target)));
    }
    if t.can_pin() {
        let target = t.clone();
        let (glyph, label) = if t.shown.is_pinned { (Icon::Unpin, "Unpin") } else { (Icon::Pin, "Pin") };
        leading.push(SwipeAction::new(glyph, label, Role::Warning, move || toggle_pinned(store, &target)));
    }
    let mut trailing = Vec::new();
    let target = t.clone();
    let label = if t.summary.is_dm { "Delete" } else { "Leave" };
    trailing.push(SwipeAction::new(Icon::Trash, label, Role::Destructive, move || confirm_leave(store, nav, &target)));
    if t.can.archive {
        let target = t.clone();
        let label = if t.summary.is_archived { "Unarchive" } else { "Archive" };
        trailing.push(SwipeAction::new(Icon::Archive, label, Role::MutedForeground, move || {
            toggle_archived(store, &target)
        }));
    }
    if t.can.notification_modes {
        let target = t.clone();
        let (glyph, label) = if t.shown.is_muted { (Icon::Bell, "Unmute") } else { (Icon::Mute, "Mute") };
        trailing.push(SwipeAction::new(glyph, label, Role::Primary, move || toggle_muted(store, &target)));
    }
    (leading, trailing)
}
