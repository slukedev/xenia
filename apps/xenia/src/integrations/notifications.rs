//! Banners for new messages while Xenia runs: one per conversation, replaced by its newest
//! message, gone once the conversation is read here or elsewhere, and opening it when pressed.
//!
//! The core decides what deserves one (`AppStore::incoming`): each conversation's mode, the app's
//! Rooms setting, and the conversation on screen. This file words it, keeps what shows, and
//! follows the person's two choices, previews and sounds.

use std::collections::{HashMap, HashSet};

use nsh_core::notifications::{Notification, NotificationPermission};
use nsh_core::platform::Lifecycle;
use nsh_core::prelude::*;
use nsh_core::storage::Storage;
use xenia_core::{AccountId, Body, ConversationRef, IncomingMessage};

use super::requests::{self, Request};
use crate::engine::{AppStore, Phase};
use crate::screens::lists::copy::body_preview;

/// What a banner may carry: past this the platforms cut it anyway.
const MAX_BODY: usize = 240;

const PREVIEWS_KEY: &str = "xenia.notify.previews";
const SOUNDS_KEY: &str = "xenia.notify.sounds";

/// The person's choices for banners, kept on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationPreferences {
    /// Who wrote and what. Off, a banner says only that a message came.
    pub show_previews: bool,
    pub sounds: bool,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self { show_previews: true, sounds: true }
    }
}

#[derive(Default)]
struct Restored(bool);

/// The choices now (reading subscribes).
pub fn preferences() -> NotificationPreferences {
    restore();
    global::<NotificationPreferences>().get()
}

/// Shows who wrote and what in banners, or only that a message came.
pub fn set_show_previews(on: bool) {
    restore();
    global::<NotificationPreferences>().update(|p| p.show_previews = on);
    save(PREVIEWS_KEY, on);
}

/// Banners play the system's sound, or none.
pub fn set_sounds(on: bool) {
    restore();
    global::<NotificationPreferences>().update(|p| p.sounds = on);
    save(SOUNDS_KEY, on);
}

fn restore() {
    let restored = global::<Restored>();
    if restored.with_untracked(|r| r.0) {
        return;
    }
    restored.set(Restored(true));
    let read = |key: &str| Storage::get_item(key).as_deref() != Some("0");
    global::<NotificationPreferences>()
        .set(NotificationPreferences { show_previews: read(PREVIEWS_KEY), sounds: read(SOUNDS_KEY) });
}

fn save(key: &str, on: bool) {
    if let Err(error) = Storage::set_item(key, if on { "1" } else { "0" }) {
        log::warn!("a notification preference wasn't saved: {error}");
    }
}

// MARK: Wording

/// The platform's id for a conversation's banner. Opaque: it reaches the system's notification
/// store, which needn't learn account or room IDs, and it stays the same across launches, so a
/// press on a banner an earlier run left still finds its conversation.
pub fn notification_id(conversation: &ConversationRef) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let fold = |hash: &mut u64, bytes: &[u8]| {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    fold(&mut hash, conversation.account_id.to_string().as_bytes());
    fold(&mut hash, &[0]);
    fold(&mut hash, conversation.id.as_bytes());
    format!("xenia.c.{hash:016x}")
}

/// The banner for `message`: titled with the conversation, the sender before the words in
/// groups. Without previews, nothing in it says who wrote or where.
pub fn notification_for(message: &IncomingMessage, preferences: NotificationPreferences) -> Notification {
    let conversation = ConversationRef { account_id: message.account_id.clone(), id: message.room_id.clone() };
    let id = notification_id(&conversation);
    let (title, body) = if preferences.show_previews {
        let preview = body_preview(&message.body, message.sender_name.as_deref());
        let body = match (&message.sender_name, &message.body, message.is_direct) {
            (Some(sender), body, false) if !matches!(body, Body::Emote { .. }) => format!("{sender}: {preview}"),
            _ => preview,
        };
        (one_line(&message.room_name, MAX_BODY), one_line(&body, MAX_BODY))
    } else {
        ("Xenia".to_owned(), "New Message".to_owned())
    };
    Notification::new(id, title, body).silent(!preferences.sounds)
}

/// `text` on one line, at most `max` characters, nothing that could steer a terminal or a
/// notification daemon.
fn one_line(text: &str, max: usize) -> String {
    let mut line = String::with_capacity(text.len().min(max * 4));
    let mut count = 0;
    let mut space = false;
    for c in text.chars() {
        if is_bidi_control(c) {
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            space = !line.is_empty();
            continue;
        }
        if count >= max {
            line.push('…');
            return line;
        }
        if space {
            line.push(' ');
            count += 1;
            space = false;
        }
        line.push(c);
        count += 1;
    }
    line
}

/// Bidirectional overrides can make a banner read as something else than it says.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}')
}

/// Whether a message the core announced still shows: never for the conversation on screen
/// while the app is in front (the core decides with what it last heard, which can lag a moment).
pub fn should_show(message: &IncomingMessage, active: bool, open: Option<&ConversationRef>) -> bool {
    let here = open.is_some_and(|open| open.account_id == message.account_id && open.id == message.room_id);
    !(active && here)
}

// MARK: What shows

/// The banners this run showed, by conversation.
#[derive(Debug, Default, Clone)]
pub struct Shown {
    by_conversation: HashMap<ConversationRef, String>,
}

impl Shown {
    pub fn insert(&mut self, conversation: ConversationRef, id: String) {
        self.by_conversation.insert(conversation, id);
    }

    /// Takes the banners of `conversations`, to close.
    pub fn take<'a>(&mut self, conversations: impl IntoIterator<Item = &'a ConversationRef>) -> Vec<String> {
        conversations.into_iter().filter_map(|c| self.by_conversation.remove(c)).collect()
    }

    /// Takes the banners of every account not in `kept`, to close.
    pub fn take_accounts_not_in(&mut self, kept: &HashSet<AccountId>) -> Vec<String> {
        let gone: Vec<ConversationRef> =
            self.by_conversation.keys().filter(|c| !kept.contains(&c.account_id)).cloned().collect();
        self.take(&gone)
    }

    pub fn conversation(&self, id: &str) -> Option<ConversationRef> {
        self.by_conversation.iter().find(|(_, shown)| *shown == id).map(|(c, _)| c.clone())
    }

    pub fn is_empty(&self) -> bool {
        self.by_conversation.is_empty()
    }
}

/// Automated runs (`XENIA_QUIET_NOTIFICATIONS=1`) never prompt or banner.
pub(crate) fn quiet() -> bool {
    cfg!(debug_assertions) && std::env::var_os("XENIA_QUIET_NOTIFICATIONS").is_some_and(|v| v != "0")
}

/// Banners for `store`'s messages, for as long as the current owner lives.
pub(crate) fn start(store: AppStore) {
    restore();
    if quiet() {
        return;
    }
    let shown = stored(Shown::default());
    announce(store, shown);
    ask_once_loaded(store);
    clear_when_read(store, shown);
    follow_presses(store, shown);
}

fn announce(store: AppStore, shown: Stored<Shown>) {
    let seen = stored(0_u64);
    effect(move || {
        let incoming = store.incoming();
        untracked(|| {
            let after = seen.get();
            let active = lifecycle() == Lifecycle::Active;
            let open = store.open_conversation();
            let preferences = preferences();
            for numbered in incoming.iter().filter(|n| n.seq > after) {
                seen.replace(numbered.seq);
                let message = &numbered.value;
                if !should_show(message, active, open.as_ref()) {
                    continue;
                }
                let conversation =
                    ConversationRef { account_id: message.account_id.clone(), id: message.room_id.clone() };
                let notification = notification_for(message, preferences);
                shown.with(|s| s.insert(conversation, notification.id.clone()));
                let answer = show_notification(notification);
                super::run_task(async move {
                    if !answer.await {
                        log::debug!("the system didn't take a banner");
                    }
                });
            }
        });
    });
}

/// Asks once, when the first conversations have loaded and the reason is clear, as the Apple
/// app does. Where the system has nothing to ask (Linux, Windows) this only reads.
fn ask_once_loaded(store: AppStore) {
    let asked = stored(false);
    effect(move || {
        if store.phase() != Phase::Ready || !store.lists_loaded() || asked.get() {
            return;
        }
        asked.replace(true);
        let answer = notification_permission();
        super::run_task(async move {
            if answer.await == NotificationPermission::Default {
                let now = request_notification_permission().await;
                log::info!("notifications: {}", now.as_str());
            }
        });
    });
}

fn clear_when_read(store: AppStore, shown: Stored<Shown>) {
    effect(move || {
        let changes = store.list_changes();
        untracked(|| {
            let read = shown.with(|s| s.take(changes.now_read.iter().chain(&changes.removed)));
            read.into_iter().for_each(close_notification);
        });
    });
    // Opening a conversation reads it: its banner goes at once, before the read receipt.
    effect(move || {
        let open = store.open_conversation();
        let active = lifecycle() == Lifecycle::Active;
        if let (Some(open), true) = (open, active) {
            untracked(|| shown.with(|s| s.take([&open])).into_iter().for_each(close_notification));
        }
    });
    effect(move || {
        let accounts = store.accounts();
        let phase = store.phase();
        untracked(|| {
            if phase == Phase::Welcome {
                if !shown.with(|s| s.is_empty()) {
                    shown.replace(Shown::default());
                }
                close_all_notifications();
                return;
            }
            let kept: HashSet<AccountId> = accounts.iter().map(|a| a.id.clone()).collect();
            let gone = shown.with(|s| s.take_accounts_not_in(&kept));
            gone.into_iter().for_each(close_notification);
        });
    });
}

/// Presses open their conversation once the lists know it; a press that started the app waits
/// for them.
fn follow_presses(store: AppStore, shown: Stored<Shown>) {
    let pressed: Signal<Option<String>> = signal(None);
    spawn(async move {
        loop {
            let id = next_notification_press().await;
            pressed.set(Some(id));
        }
    });
    effect(move || {
        let Some(id) = pressed.get() else { return };
        if !store.lists_loaded() && store.phase() != Phase::Welcome {
            return;
        }
        untracked(|| {
            pressed.set(None);
            let known = shown.with(|s| s.conversation(&id));
            let conversation =
                known.or_else(|| store.directory().by_ref.keys().find(|c| notification_id(c) == id).cloned());
            requests::send(match conversation {
                Some(conversation) => Request::Open { conversation, event_id: None },
                None => Request::Show,
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> AccountId {
        serde_json::from_value(serde_json::json!("6f9619ff-8b86-d011-b42d-00c04fc964ff")).expect("an account id")
    }

    fn message(body: Body, sender: Option<&str>, direct: bool) -> IncomingMessage {
        IncomingMessage {
            account_id: account(),
            room_id: "!room:example.org".into(),
            room_name: "Design".into(),
            is_direct: direct,
            sender_name: sender.map(str::to_owned),
            body,
            is_ping: false,
            timestamp_ms: 1,
            avatar_url: None,
            avatar_seed: String::new(),
            sender_id: Some("@maya:example.org".into()),
            sender_full_name: Some("Maya Lin".into()),
            sender_avatar_url: None,
            picture: None,
            event_id: Some("$event".into()),
        }
    }

    fn text(text: &str) -> Body {
        Body::Text { text: text.into() }
    }

    #[test]
    fn a_group_message_names_the_conversation_then_the_sender() {
        let n = notification_for(&message(text("Lunch?"), Some("Maya"), false), NotificationPreferences::default());
        assert_eq!(n.title, "Design");
        assert_eq!(n.body, "Maya: Lunch?");
        assert!(!n.silent);
    }

    #[test]
    fn a_direct_message_is_just_the_words() {
        let n = notification_for(&message(text("Hi"), None, true), NotificationPreferences::default());
        assert_eq!(n.body, "Hi");
    }

    #[test]
    fn an_emote_reads_as_a_sentence() {
        let n = notification_for(
            &message(Body::Emote { text: "waves".into() }, Some("Maya"), false),
            NotificationPreferences::default(),
        );
        assert_eq!(n.body, "Maya waves");
    }

    #[test]
    fn without_previews_nothing_says_who_or_where() {
        let preferences = NotificationPreferences { show_previews: false, sounds: true };
        let n = notification_for(&message(text("secret plans"), Some("Maya"), false), preferences);
        assert_eq!((n.title.as_str(), n.body.as_str()), ("Xenia", "New Message"));
        assert!(!n.id.contains("room") && !n.id.contains("example"));
    }

    #[test]
    fn sounds_off_is_silent() {
        let preferences = NotificationPreferences { show_previews: true, sounds: false };
        assert!(notification_for(&message(text("x"), None, true), preferences).silent);
    }

    #[test]
    fn one_conversation_keeps_one_banner_and_two_accounts_keep_theirs_apart() {
        let a = ConversationRef { account_id: account(), id: "!room:example.org".into() };
        let other =
            serde_json::from_value(serde_json::json!("7f9619ff-8b86-d011-b42d-00c04fc964ff")).expect("an account id");
        let b = ConversationRef { account_id: other, id: "!room:example.org".into() };
        let first = notification_for(&message(text("one"), Some("Maya"), false), NotificationPreferences::default());
        let second = notification_for(&message(text("two"), Some("Ana"), false), NotificationPreferences::default());
        assert_eq!(first.id, second.id);
        assert_eq!(first.id, notification_id(&a));
        assert_ne!(notification_id(&a), notification_id(&b));
        assert!(notification_id(&a).starts_with("xenia.c.") && notification_id(&a).len() == 24);
    }

    #[test]
    fn text_is_one_bounded_line_without_controls() {
        let n = notification_for(
            &message(text("line one\nline\u{202E}two\u{7}  end"), None, true),
            NotificationPreferences::default(),
        );
        assert_eq!(n.body, "line one linetwo end");
        let long = "a".repeat(1000);
        let n = notification_for(&message(text(&long), None, true), NotificationPreferences::default());
        assert_eq!(n.body.chars().count(), MAX_BODY + 1);
        assert!(n.body.ends_with('…'));
    }

    #[test]
    fn the_open_conversation_stays_quiet_only_while_in_front() {
        let m = message(text("x"), None, true);
        let here = ConversationRef { account_id: account(), id: m.room_id.clone() };
        let elsewhere = ConversationRef { account_id: account(), id: "!other:example.org".into() };
        assert!(!should_show(&m, true, Some(&here)));
        assert!(should_show(&m, false, Some(&here)));
        assert!(should_show(&m, true, Some(&elsewhere)));
        assert!(should_show(&m, true, None));
    }

    #[test]
    fn reading_or_removing_takes_the_banners_away() {
        let a = ConversationRef { account_id: account(), id: "!a:example.org".into() };
        let b = ConversationRef { account_id: account(), id: "!b:example.org".into() };
        let mut shown = Shown::default();
        shown.insert(a.clone(), notification_id(&a));
        shown.insert(b.clone(), notification_id(&b));
        assert_eq!(shown.conversation(&notification_id(&b)), Some(b.clone()));
        assert_eq!(shown.take([&a]), vec![notification_id(&a)]);
        assert!(shown.take([&a]).is_empty());
        assert_eq!(shown.take_accounts_not_in(&HashSet::new()), vec![notification_id(&b)]);
        assert!(shown.is_empty());
    }
}
