//! The records apps read. They're view-ready: an app draws them without asking the SDK anything.

use crate::{
    content::{Body, Note},
    ids::AccountId,
};

/// Who a network engine is signed in as, as it reports it to the account layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Account {
    pub user_id: String,
    pub display_name: Option<String>,
    /// A media handle; load it with `Messenger::load_avatar`.
    pub avatar_url: Option<String>,
    pub device_id: String,
    /// The server's address, like "https://matrix.example.org".
    pub homeserver: String,
}

/// Where a network engine's session stands, as it reports it to the account layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SessionState {
    /// Reading the saved session at launch.
    Restoring,
    /// No one is signed in. `reason` says why the last session ended, when it ended by itself.
    SignedOut {
        reason: Option<SignOutReason>,
    },
    SignedIn {
        account: Account,
    },
}

/// Why an account stopped being signed in by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SignOutReason {
    /// The server revoked the session: signed out from another device, or the password changed.
    SessionRevoked,
    /// The saved session couldn't be opened on this device just now. It's kept, and the next
    /// launch tries again; signing in replaces it.
    RestoreFailed,
    /// This device's encryption keys aren't the ones its account knows it by (another copy of
    /// the app, or a reinstall, made new ones), so nothing it sends could be read or verified.
    /// It isn't used; signing in again makes a new device and ends this one.
    KeysChanged,
}

/// An account's connection to its server, for the "Connecting…" and offline indicators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ConnectionState {
    /// Starting up, or catching up after a pause.
    Connecting,
    Connected,
    /// No network: messages wait and send when the connection returns.
    Offline,
    /// The server is reachable but sync keeps failing.
    Error,
}

/// Which list a conversation lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum, serde::Serialize, serde::Deserialize)]
pub enum Scope {
    /// Direct chats: one to one, or a small personal group marked direct.
    Chats,
    /// Groups and public rooms.
    Rooms,
}

/// A list's filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ListFilter {
    All,
    Unread,
    Pinned,
    /// Only archived conversations, which every other filter leaves out.
    Archived,
}

/// What a conversation row's leading dot says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum, serde::Serialize, serde::Deserialize)]
pub enum UnreadKind {
    None,
    Unread,
    /// Someone mentioned you: shown even when the conversation is muted.
    Mention,
}

/// How a room notifies this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum, serde::Serialize, serde::Deserialize)]
pub enum NotificationMode {
    AllMessages,
    MentionsOnly,
    Mute,
}

/// Whether a conversation is end-to-end encrypted, in any network's terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum, serde::Serialize, serde::Deserialize)]
pub enum EncryptionState {
    /// Only the people in it can read it.
    Encrypted { protocol: EncryptionProtocol },
    /// The server can read it; it could be turned on (the header shows an open lock).
    NotEncrypted,
    /// It can't be encrypted here: the other side publishes no keys, or the group is public.
    Unavailable,
    /// Not known yet (a conversation that hasn't finished loading).
    Unknown,
}

/// The end-to-end encryption a network uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum, serde::Serialize, serde::Deserialize)]
pub enum EncryptionProtocol {
    /// Matrix's Olm and Megolm.
    Megolm,
    /// XMPP's OMEMO 0.3 (`eu.siacs.conversations.axolotl`).
    Omemo,
    /// XMPP's OMEMO 2 (`urn:xmpp:omemo:2`), used when every device in the conversation has it.
    Omemo2,
}

impl EncryptionState {
    pub fn is_encrypted(self) -> bool {
        matches!(self, Self::Encrypted { .. })
    }
}

/// A conversation, as the lists show it.
#[derive(Debug, Clone, PartialEq, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct ConversationSummary {
    /// The account it belongs to: with `id`, the conversation's `ConversationRef`.
    pub account_id: AccountId,
    /// The network's own ID for it (a Matrix room ID, an XMPP address).
    pub id: String,
    /// Changes whenever anything in this record does, and never repeats in a process: two
    /// summaries with the same account, ID and version are the same.
    pub version: u64,
    pub name: String,
    /// An `mxc://` URL: the room's photo, or for a DM the other person's.
    pub avatar_url: Option<String>,
    /// Picks the avatar's color and initials when there's no photo: the other person's ID for a
    /// DM, the room's ID otherwise.
    pub avatar_seed: String,
    /// For a DM, the other person's user ID.
    pub dm_user_id: Option<String>,
    pub scope: Scope,
    pub is_direct: bool,
    /// A direct chat with exactly one other person.
    pub is_dm: bool,
    pub encryption: EncryptionState,
    /// Pinned above the list (a Matrix favourite).
    pub is_pinned: bool,
    /// Where the person put this pin among the others, from 0 to 1 (Matrix: the favourite tag's
    /// `order`). Pins without one follow, by name.
    pub pin_order: Option<f64>,
    pub is_low_priority: bool,
    /// Put away in Archived, out of the main list and its badges, on every device.
    pub is_archived: bool,
    pub is_invite: bool,
    pub is_public: bool,
    /// For invitations: who invited me.
    pub inviter_name: Option<String>,
    pub topic: Option<String>,
    /// The room's address, like "#design:example.org".
    pub alias: Option<String>,
    pub member_count: u64,
    pub unread_count: u64,
    pub mention_count: u64,
    pub is_marked_unread: bool,
    pub is_muted: bool,
    /// The room's own setting, or `AllMessages` when it has none (see `has_own_notification_mode`).
    pub notification_mode: NotificationMode,
    /// The person chose a mode for this room. Without one, `effective_notification_mode` applies
    /// the app's defaults.
    pub has_own_notification_mode: bool,
    /// Wants attention (counts toward the tab badge and the Unread filter).
    pub is_unread: bool,
    pub unread_kind: UnreadKind,
    pub pinned_event_ids: Vec<String>,
    pub preview: RoomPreview,
    /// When the latest activity happened, for sorting and the row's time. Zero when unknown.
    pub timestamp_ms: i64,
    /// Unsent text in the composer, shown as "Draft" in the list.
    pub draft: Option<String>,
    /// The latest message I sent is still sending, or failed.
    pub last_send_state: Option<SendState>,
    /// Renaming it changes only what I call it (an XMPP contact's name, or a group's bookmark
    /// when I don't own the group), not its name for everyone in it. The app says so beside
    /// the name field.
    #[uniffi(default = false)]
    #[serde(default)]
    pub renames_only_for_me: bool,
    /// For invitations: who invited me, by address (a Matrix user ID, an XMPP address), shown
    /// beside `inviter_name` since anyone can take any name.
    #[uniffi(default = None)]
    #[serde(default)]
    pub inviter_id: Option<String>,
    /// The conversation has at least one thread. Matrix only; false for invitations.
    #[uniffi(default = false)]
    #[serde(default)]
    pub has_threads: bool,
    /// A group I should be in that couldn't be joined (refused, gone, or unreachable), shown
    /// as such. XMPP only.
    #[uniffi(default = false)]
    #[serde(default)]
    pub join_failed: bool,
}

/// The archived conversations in a list, for the row that leads to them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ArchiveSummary {
    pub count: u32,
    /// How many of them have something new.
    pub unread: u32,
}

/// The second line of a conversation row.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum, serde::Serialize, serde::Deserialize)]
pub enum RoomPreview {
    /// An invitation; `inviter` is the inviter's name if known.
    Invite { inviter: Option<String> },
    /// Nothing to show yet. `is_encrypted` lets the app say so.
    Empty { is_encrypted: bool },
    /// A message. `sender` is set when the app should prefix it ("Maya: ", "You: "): in groups,
    /// and for my own messages outside one-to-one chats.
    Message { sender: Option<PreviewSender>, body: Body, mentions_me: bool, is_own: bool },
    /// A change to the conversation ("Maya joined"), which reads without a sender.
    Note { note: Note },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum, serde::Serialize, serde::Deserialize)]
pub enum PreviewSender {
    You,
    /// Someone else, by first name.
    Other {
        first_name: String,
    },
}

/// Where a message I sent stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum, serde::Serialize, serde::Deserialize)]
pub enum SendState {
    Sending,
    Sent,
    Failed,
}

impl ConversationSummary {
    pub(crate) fn reference(&self) -> crate::ids::ConversationRef {
        crate::ids::ConversationRef::new(&self.account_id, self.id.clone())
    }

    /// The same summary, ignoring its version, for deciding whether anything changed.
    pub(crate) fn same_content(&self, other: &Self) -> bool {
        self.version == other.version || Self { version: other.version, ..self.clone() } == *other
    }
}

/// Someone in a conversation or the server's directory.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Person {
    pub user_id: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
}

impl Person {
    pub fn name(&self) -> String {
        self.display_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| self.user_id.clone())
    }
}

/// A member of a room.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Member {
    pub user_id: String,
    pub name: String,
    pub avatar_url: Option<String>,
    /// Invited but hasn't joined yet.
    pub is_invited: bool,
    /// Can moderate: remove people, change settings.
    pub is_admin: bool,
    pub is_you: bool,
}

/// What I may change in a room, as its power levels allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, uniffi::Record)]
pub struct RoomPowers {
    pub rename: bool,
    pub topic: bool,
}
