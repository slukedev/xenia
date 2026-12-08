//! How conversations read and what they share, kept on this device under `xenia.*` keys with the
//! Apple app's defaults. Settings writes them; the conversation screens read them (reading
//! subscribes).

use nsh_core::prelude::*;
use nsh_core::storage::Storage;

/// The person palette's Blue, Messages' own: my bubbles' color when they don't match the account.
pub const DEFAULT_BUBBLE_COLOR: usize = 4;
/// How many colors the person palette has (`theme::person_color`).
const PALETTE: usize = 9;

/// The choices, all at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConversationPrefs {
    /// Others see when I'm typing.
    pub typing_status: bool,
    /// Links show a card, fetched by my server.
    pub link_previews: bool,
    /// Cards in encrypted conversations too, which shows my server the link.
    pub encrypted_link_previews: bool,
    /// Each person's name in a group gets their own color; off, names are muted.
    pub color_code_people: bool,
    /// My bubbles wear the color of the account a conversation is in; off, `bubble_color`.
    pub bubbles_match_account: bool,
    /// The person palette index my bubbles wear when they don't match the account.
    pub bubble_color: usize,
    /// Threads sits beside a conversation's name, not only in its details.
    pub threads_button: bool,
    /// Mentions sits beside a group's name, not only in its details.
    pub mentions_button: bool,
}

impl Default for ConversationPrefs {
    fn default() -> Self {
        Self {
            typing_status: true,
            link_previews: true,
            encrypted_link_previews: false,
            color_code_people: false,
            bubbles_match_account: true,
            bubble_color: DEFAULT_BUBBLE_COLOR,
            threads_button: false,
            mentions_button: false,
        }
    }
}

impl ConversationPrefs {
    /// Whether to ask the server for link cards in a conversation.
    pub fn fetches_link_previews(&self, encrypted: bool) -> bool {
        self.link_previews && (!encrypted || self.encrypted_link_previews)
    }
}

const TYPING: &str = "xenia.typing-status";
const LINK_PREVIEWS: &str = "xenia.link-previews";
const ENCRYPTED_LINK_PREVIEWS: &str = "xenia.link-previews-encrypted";
const COLOR_CODE: &str = "xenia.color-code-people";
const BUBBLES_MATCH: &str = "xenia.bubbles-match-account";
const BUBBLE_COLOR: &str = "xenia.bubble-color";
const THREADS_BUTTON: &str = "xenia.threads-button";
const MENTIONS_BUTTON: &str = "xenia.mentions-button";

#[derive(Default)]
struct Restored(bool);

fn read_flag(key: &str, default: bool) -> bool {
    match Storage::get_item(key).as_deref() {
        Some("1") => true,
        Some("0") => false,
        _ => default,
    }
}

/// A palette index, or `None` for anything else (a value from a newer build, or damaged).
fn valid_color(saved: Option<&str>) -> Option<usize> {
    saved?.parse::<usize>().ok().filter(|i| *i < PALETTE)
}

fn write(key: &str, value: &str) {
    if let Err(error) = Storage::set_item(key, value) {
        log::warn!("a conversation preference wasn't saved: {error}");
    }
}

fn restore() {
    let restored = global::<Restored>();
    if restored.with_untracked(|r| r.0) {
        return;
    }
    restored.set(Restored(true));
    let d = ConversationPrefs::default();
    global::<ConversationPrefs>().set(ConversationPrefs {
        typing_status: read_flag(TYPING, d.typing_status),
        link_previews: read_flag(LINK_PREVIEWS, d.link_previews),
        encrypted_link_previews: read_flag(ENCRYPTED_LINK_PREVIEWS, d.encrypted_link_previews),
        color_code_people: read_flag(COLOR_CODE, d.color_code_people),
        bubbles_match_account: read_flag(BUBBLES_MATCH, d.bubbles_match_account),
        bubble_color: valid_color(Storage::get_item(BUBBLE_COLOR).as_deref()).unwrap_or(d.bubble_color),
        threads_button: read_flag(THREADS_BUTTON, d.threads_button),
        mentions_button: read_flag(MENTIONS_BUTTON, d.mentions_button),
    });
}

/// Every choice now (reading subscribes).
pub fn conversation_prefs() -> ConversationPrefs {
    restore();
    global::<ConversationPrefs>().get()
}

fn change(key: &str, value: &str, apply: impl FnOnce(&mut ConversationPrefs)) {
    restore();
    global::<ConversationPrefs>().update(apply);
    write(key, value);
}

fn flag(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

pub fn typing_status() -> bool {
    conversation_prefs().typing_status
}

pub fn link_previews() -> bool {
    conversation_prefs().link_previews
}

pub fn encrypted_link_previews() -> bool {
    conversation_prefs().encrypted_link_previews
}

pub fn set_typing_status(on: bool) {
    change(TYPING, flag(on), |p| p.typing_status = on);
}

pub fn set_link_previews(on: bool) {
    change(LINK_PREVIEWS, flag(on), |p| p.link_previews = on);
}

pub fn set_encrypted_link_previews(on: bool) {
    change(ENCRYPTED_LINK_PREVIEWS, flag(on), |p| p.encrypted_link_previews = on);
}

pub fn set_color_code_people(on: bool) {
    change(COLOR_CODE, flag(on), |p| p.color_code_people = on);
}

pub fn set_bubbles_match_account(on: bool) {
    change(BUBBLES_MATCH, flag(on), |p| p.bubbles_match_account = on);
}

/// Ignores an index outside the palette.
pub fn set_bubble_color(index: usize) {
    if index < PALETTE {
        change(BUBBLE_COLOR, &index.to_string(), |p| p.bubble_color = index);
    }
}

pub fn set_threads_button(on: bool) {
    change(THREADS_BUTTON, flag(on), |p| p.threads_button = on);
}

pub fn set_mentions_button(on: bool) {
    change(MENTIONS_BUTTON, flag(on), |p| p.mentions_button = on);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_palette_indices_are_colors() {
        assert_eq!(valid_color(Some("4")), Some(4));
        assert_eq!(valid_color(Some("8")), Some(8));
        assert_eq!(valid_color(Some("9")), None);
        assert_eq!(valid_color(Some("-1")), None);
        assert_eq!(valid_color(Some("blue")), None);
        assert_eq!(valid_color(None), None);
    }

    #[test]
    fn encrypted_conversations_need_both_switches() {
        let mut prefs = ConversationPrefs::default();
        assert!(prefs.fetches_link_previews(false));
        assert!(!prefs.fetches_link_previews(true));
        prefs.encrypted_link_previews = true;
        assert!(prefs.fetches_link_previews(true));
        prefs.link_previews = false;
        assert!(!prefs.fetches_link_previews(false));
        assert!(!prefs.fetches_link_previews(true));
    }
}
