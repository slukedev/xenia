//! The records the engine hands out. Times are milliseconds since the Unix epoch.

use std::time::Duration;

use jid::BareJid;

use crate::error::XmppError;

/// Where the connection stands, for "Connecting…" and offline indicators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// Not started, or stopped with `disconnect()`.
    Disconnected,
    /// Trying to connect, or to resume a dropped session.
    Connecting,
    /// Online and bound.
    Connected,
    /// The app paused the connection (`pause()`); the session can still resume.
    Paused,
    /// The last attempt failed; the next one starts after `retry_in` (or sooner on
    /// `network_changed()`).
    WaitingToRetry { retry_in: Duration, error: XmppError },
    /// Stopped by a failure that retrying won't fix (wrong password, untrusted certificate).
    /// A new password, `network_changed()` or `resume()` tries again.
    Failed(XmppError),
}

impl ConnectionState {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// RFC 6121 subscription state of a contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Subscription {
    #[default]
    None,
    /// We see their presence.
    To,
    /// They see ours.
    From,
    Both,
}

impl Subscription {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::To => "to",
            Self::From => "from",
            Self::Both => "both",
        }
    }

    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "to" => Self::To,
            "from" => Self::From,
            "both" => Self::Both,
            _ => Self::None,
        }
    }

    /// They may see our presence (and get delivery receipts from us).
    pub fn shares_ours(self) -> bool {
        matches!(self, Self::From | Self::Both)
    }
}

/// How available someone is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Offline,
    Available,
    Chatty,
    Away,
    ExtendedAway,
    DoNotDisturb,
}

/// Someone's presence, folded over their devices: the most available one wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceInfo {
    pub availability: Availability,
    pub status: Option<String>,
    /// Devices online.
    pub devices: u32,
}

/// Someone in the roster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contact {
    pub jid: BareJid,
    /// The name the person gave them in the roster.
    pub name: Option<String>,
    pub subscription: Subscription,
    /// We asked to see their presence and they haven't answered.
    pub pending_out: bool,
    pub groups: Vec<String>,
    /// The nickname they publish (XEP-0172 or vCard).
    pub nickname: Option<String>,
    /// SHA-1 of their avatar, when one is known; load it with `XmppAccount::avatar`.
    pub avatar_hash: Option<String>,
    pub presence: PresenceInfo,
}

impl Contact {
    /// The roster name, else their nickname, else the address.
    pub fn display_name(&self) -> String {
        self.name.clone().or_else(|| self.nickname.clone()).unwrap_or_else(|| self.jid.to_string())
    }
}

/// Someone asking to see our presence (shown as an invitation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionRequest {
    pub from: BareJid,
    pub nickname: Option<String>,
    pub received_ms: i64,
}

/// One-to-one or group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationKind {
    Chat,
    Group,
}

impl ConversationKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Group => "group",
        }
    }

    pub(crate) fn parse(text: &str) -> Self {
        if text == "group" { Self::Group } else { Self::Chat }
    }
}

/// A conversation, as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub jid: BareJid,
    pub kind: ConversationKind,
    /// The roster name, the bookmark's or the room's name.
    pub name: Option<String>,
    pub last_message: Option<Message>,
    pub unread_count: u32,
    pub last_activity_ms: i64,
    /// A room's subject.
    pub subject: Option<String>,
    /// Our nickname in a room.
    pub nick: Option<String>,
    /// We're in the room now.
    pub joined: bool,
    pub archived: bool,
}

/// A message's local id: stable, increasing with arrival, never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageId(pub i64);

/// Who wrote a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    /// The real address, when known (always in one-to-one chats; in rooms that show them).
    pub jid: Option<BareJid>,
    /// The room nickname.
    pub nick: Option<String>,
    /// The room's stable id for the sender (XEP-0421).
    pub occupant_id: Option<String>,
}

/// A file a message points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// Always https.
    pub url: String,
    pub name: Option<String>,
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub description: Option<String>,
}

/// How far a message I sent got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendState {
    /// Waiting for a connection or written but not confirmed by the server.
    Pending,
    /// Written to the server; no stream management to confirm it.
    Sent,
    /// The server confirmed it has it (XEP-0198), or it came back from the archive or room.
    Acked,
    Failed,
}

impl SendState {
    pub(crate) fn to_db(self) -> i64 {
        match self {
            Self::Pending => 0,
            Self::Sent => 1,
            Self::Acked => 2,
            Self::Failed => 3,
        }
    }

    pub(crate) fn from_db(value: i64) -> Self {
        match value {
            1 => Self::Sent,
            2 => Self::Acked,
            3 => Self::Failed,
            _ => Self::Pending,
        }
    }
}

/// A message taken back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retraction {
    /// A room moderator removed it, not its sender.
    pub by_moderator: bool,
    pub reason: Option<String>,
}

/// What a message answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyRef {
    /// The referenced message's wire id (stanza-id in rooms).
    pub id: String,
    /// Its author, as given.
    pub to: Option<String>,
    /// The local message, when we have it.
    pub message: Option<MessageId>,
}

/// One emoji on a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionSummary {
    pub emoji: String,
    pub count: u32,
    /// Addresses (one-to-one) or nicknames/occupant ids (rooms) of who reacted.
    pub senders: Vec<String>,
    pub includes_me: bool,
}

/// A message in a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub conversation: BareJid,
    pub is_outgoing: bool,
    pub sender: Sender,
    /// The text, without reply fallbacks. `None` when retracted or for file-only messages.
    pub body: Option<String>,
    pub attachment: Option<Attachment>,
    pub timestamp_ms: i64,
    pub is_edited: bool,
    pub retraction: Option<Retraction>,
    pub reply_to: Option<ReplyRef>,
    pub reactions: Vec<ReactionSummary>,
    /// For my own messages.
    pub send_state: Option<SendState>,
    /// The recipient's device got it (XEP-0184).
    pub delivered: bool,
    /// The recipient read it (XEP-0333).
    pub displayed: bool,
    pub encrypted: bool,
    /// Wire ids, for whoever needs to refer to the message elsewhere.
    pub message_id: Option<String>,
    pub origin_id: Option<String>,
    pub stanza_id: Option<String>,
}

/// One page of a timeline, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessagePage {
    pub messages: Vec<Message>,
    /// Older messages exist locally before this page.
    pub has_more_before: bool,
}

/// A room someone else is in, with their role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occupant {
    pub nick: String,
    pub occupant_id: Option<String>,
    pub jid: Option<BareJid>,
    pub role: String,
    pub affiliation: String,
    pub availability: Availability,
}

/// A saved room (XEP-0402).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub room: BareJid,
    pub name: Option<String>,
    pub nick: Option<String>,
    pub autojoin: bool,
}

/// Typing notifications (XEP-0085).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatState {
    Active,
    Composing,
    Paused,
    Inactive,
    Gone,
}

/// A cached avatar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Avatar {
    /// SHA-1, lowercase hex.
    pub hash: String,
    pub mime: Option<String>,
    pub bytes: Vec<u8>,
}

/// What the server can do, as discovered after connecting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerInfo {
    pub features: Vec<String>,
    pub upload_service: Option<BareJid>,
    pub upload_max_bytes: Option<u64>,
    pub supports_push: bool,
    pub supports_mam: bool,
    pub supports_invites: bool,
}

/// What happened, for the app to update itself. Records come with the events that change them,
/// so a listener rarely needs to read back.
#[derive(Debug, Clone)]
pub enum XmppEvent {
    ConnectionChanged(ConnectionState),
    /// Contacts changed; read `roster()`.
    RosterChanged,
    PresenceChanged {
        jid: BareJid,
        presence: PresenceInfo,
    },
    SubscriptionRequest(SubscriptionRequest),
    /// The conversation list changed (new conversation, last message, unread counts).
    ConversationsChanged,
    MessagesAdded {
        conversation: BareJid,
        messages: Vec<Message>,
    },
    MessagesUpdated {
        conversation: BareJid,
        messages: Vec<Message>,
    },
    MessagesRemoved {
        conversation: BareJid,
        ids: Vec<MessageId>,
    },
    Typing {
        conversation: BareJid,
        from: String,
        state: ChatState,
    },
    RoomJoined {
        room: BareJid,
    },
    RoomLeft {
        room: BareJid,
        error: Option<XmppError>,
    },
    OccupantsChanged {
        room: BareJid,
    },
    RoomInvite {
        room: BareJid,
        from: BareJid,
        reason: Option<String>,
        password: Option<String>,
    },
    BookmarksChanged,
    BlocklistChanged,
    AvatarChanged {
        jid: BareJid,
    },
    /// An archive finished catching up after a connect or join.
    HistorySynced {
        archive: BareJid,
    },
    /// Something failed in the background.
    Error(XmppError),
}
