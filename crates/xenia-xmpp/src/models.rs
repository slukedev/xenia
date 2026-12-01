//! The records the engine hands out. Times are milliseconds since the Unix epoch.

use std::time::Duration;

use jid::{BareJid, FullJid, Jid};

use crate::error::XmppError;
pub use xenia_omemo::Fingerprint;

/// Anything that names a conversation: a contact or a room ([`BareJid`]), one person in a room
/// for private messages ([`FullJid`]), or either as a [`Jid`].
pub trait ConversationJid {
    /// The conversation's address: bare for chats and rooms, full for private messages.
    fn conversation_jid(&self) -> Jid;
}

impl ConversationJid for BareJid {
    fn conversation_jid(&self) -> Jid {
        Jid::from(self.clone())
    }
}

impl ConversationJid for FullJid {
    fn conversation_jid(&self) -> Jid {
        Jid::from(self.clone())
    }
}

impl ConversationJid for Jid {
    fn conversation_jid(&self) -> Jid {
        self.clone()
    }
}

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

/// One-to-one, group, or private messages with someone in a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationKind {
    Chat,
    Group,
    /// Private messages with one occupant of a room (XEP-0045 §7.5). The conversation's address
    /// is the occupant's (`room@service/nick`).
    Private,
}

impl ConversationKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Group => "group",
            Self::Private => "private",
        }
    }

    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "group" => Self::Group,
            "private" => Self::Private,
            _ => Self::Chat,
        }
    }
}

/// A conversation, as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    /// Bare for chats and rooms; `room@service/nick` for private messages in a room.
    pub jid: Jid,
    pub kind: ConversationKind,
    /// The roster name, the bookmark's or the room's name.
    pub name: Option<String>,
    pub last_message: Option<Message>,
    pub unread_count: u32,
    /// Messages up to this time are read, here or on another device of the account.
    pub last_read_ms: i64,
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
    /// https, or `aesgcm://` for a file encrypted end to end (XEP-0454): the key travels in the
    /// URL's fragment, so treat the URL like the message text. Download either with
    /// `XmppAccount::download_to`.
    pub url: String,
    pub name: Option<String>,
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub description: Option<String>,
}

/// How far a message I sent got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendState {
    /// Waiting for a connection or written but not confirmed by the server. Pending messages are
    /// sent again on every new session until the server confirms them, or until
    /// [`Timeouts::outbox_expiry`](crate::Timeouts::outbox_expiry) has passed.
    Pending,
    /// Written to the server; no stream management to confirm it.
    Sent,
    /// The server confirmed it has it (XEP-0198), or it came back from the archive or room.
    Acked,
    /// The server bounced it, or it couldn't be delivered in time. `XmppAccount::retry_message`
    /// sends it again.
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

/// How far I trust an OMEMO device (XEP-0384), see `XmppAccount::omemo_devices`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceTrust {
    /// New after I verified another device of the account: I have to decide. Nothing is
    /// encrypted for it meanwhile, and sending fails with
    /// [`EncryptionError::UndecidedDevices`] until I do.
    Undecided,
    /// Trusted without verification (Blind Trust Before Verification, or accepted).
    BlindlyTrusted,
    /// I compared its fingerprint.
    Verified,
    /// I rejected it: it never gets a key.
    Distrusted,
}

impl DeviceTrust {
    /// Messages are encrypted for it.
    pub fn is_trusted(self) -> bool {
        matches!(self, Self::BlindlyTrusted | Self::Verified)
    }

    pub(crate) fn to_db(self) -> i64 {
        match self {
            Self::Undecided => 0,
            Self::BlindlyTrusted => 1,
            Self::Verified => 2,
            Self::Distrusted => 3,
        }
    }

    pub(crate) fn from_db(value: i64) -> Option<Self> {
        Some(match value {
            0 => Self::Undecided,
            1 => Self::BlindlyTrusted,
            2 => Self::Verified,
            3 => Self::Distrusted,
            _ => return None,
        })
    }
}

impl EncryptionState {
    /// Messages are encrypted.
    pub fn is_on(self) -> bool {
        matches!(self, Self::On { .. })
    }
}

impl From<xenia_omemo::Trust> for DeviceTrust {
    fn from(trust: xenia_omemo::Trust) -> Self {
        match trust {
            xenia_omemo::Trust::Undecided => Self::Undecided,
            xenia_omemo::Trust::BlindlyTrusted => Self::BlindlyTrusted,
            xenia_omemo::Trust::Verified => Self::Verified,
            xenia_omemo::Trust::Distrusted => Self::Distrusted,
        }
    }
}

/// How an end-to-end encrypted message reached us.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageEncryption {
    /// The OMEMO device that sent it. `None` for my own messages sent from this device.
    pub sender_device: Option<u32>,
    /// How far I trusted that device when the message arrived. `None` when it couldn't be
    /// decrypted or is my own.
    pub sender_trust: Option<DeviceTrust>,
    /// It couldn't be decrypted here. The body is a placeholder.
    pub failed: bool,
    /// A message that failed is tried again, as its session may still arrive (a key exchange
    /// read later, an unknown room member's devices). Without it, this device can never read
    /// the message: it wasn't encrypted for it, or its keys are gone.
    pub retrying: bool,
}

impl MessageEncryption {
    /// Show a warning: the sender's device is one I haven't accepted, or have rejected.
    pub fn from_untrusted_device(&self) -> bool {
        self.sender_trust.is_some_and(|trust| !trust.is_trusted())
    }
}

/// A message in a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    /// The conversation's address, as in [`Conversation::jid`].
    pub conversation: Jid,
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
    /// End-to-end encrypted (OMEMO) or not.
    pub encrypted: bool,
    /// For encrypted messages: the sending device and its trust.
    pub encryption: Option<MessageEncryption>,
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
    /// The room's password. Kept in the host's [`SecretStore`](crate::SecretStore) and in the
    /// private bookmark on the server, never in the database. Saving with `None` keeps the one
    /// already stored.
    pub password: Option<String>,
}

/// An invitation to a group (XEP-0249 or mediated), kept until it's accepted or declined. A
/// password that came with it is in the host's [`SecretStore`](crate::SecretStore), never in
/// the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomInvitation {
    pub room: BareJid,
    pub from: BareJid,
    pub reason: Option<String>,
    pub received_ms: i64,
}

/// How a conversation is marked on every device of the account: pinned (with its place among
/// the pins) and marked unread. Synced through a private PEP node (`urn:xenia:pins:0`) only the
/// account can read.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversationMark {
    /// A chat or group (bare), or private messages in a group (the occupant's full address).
    pub conversation: Jid,
    pub pinned: bool,
    /// Where it sits among the pins, from 0 to 1; `None` for pins without a place.
    pub pin_order: Option<f64>,
    pub marked_unread: bool,
}

impl ConversationMark {
    /// A mark that marks nothing (and is removed from the server).
    pub fn is_empty(&self) -> bool {
        !self.pinned && !self.marked_unread
    }
}

/// A message the server's archive found by its words (XEP-0431), without storing it here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveHit {
    /// Its id in the archive, the stanza-id a stored copy has.
    pub archive_id: String,
    /// The one-to-one conversation it's in.
    pub conversation: BareJid,
    pub outgoing: bool,
    pub body: String,
    pub timestamp_ms: i64,
}

/// One page of an archive search, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchiveSearchPage {
    pub hits: Vec<ArchiveHit>,
    /// Pass back to read the page before this one; `None` at the start of the archive.
    pub before: Option<String>,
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
        conversation: Jid,
        messages: Vec<Message>,
    },
    MessagesUpdated {
        conversation: Jid,
        messages: Vec<Message>,
    },
    MessagesRemoved {
        conversation: Jid,
        ids: Vec<MessageId>,
    },
    Typing {
        conversation: Jid,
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
    /// Pins, their order or marked-unread changed, here or on another device. Read
    /// `conversation_marks`.
    MarksChanged,
    BlocklistChanged,
    AvatarChanged {
        jid: BareJid,
    },
    /// What the server offers was learned again after a connect; read `server_info`.
    ServerDiscovered,
    /// An archive finished catching up after a connect or join.
    HistorySynced {
        archive: BareJid,
    },
    /// Someone's OMEMO devices changed (their published list, or my trust in one). Read
    /// `omemo_devices`; an open conversation may want `encryption_state` again.
    DevicesChanged {
        jid: BareJid,
    },
    /// Something failed in the background.
    Error(XmppError),
}

/// Whether a conversation is end-to-end encrypted (OMEMO, XEP-0384).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptionState {
    /// Messages are encrypted. Sending fails with [`XmppError::Encryption`] rather than going
    /// out in the clear when that isn't possible.
    On {
        /// OMEMO 2 when every device of the conversation gets it; OMEMO 0.3 when any device
        /// falls back to it (the others still get OMEMO 2).
        version: crate::omemo::OmemoVersion,
    },
    /// Messages go out in the clear (the person turned encryption off, or the contact has no
    /// OMEMO devices and nobody turned it on).
    Off,
    /// The conversation can't be encrypted: a public or semi-anonymous room, where the real
    /// addresses OMEMO needs aren't known, or private messages in a room.
    Unavailable,
}

/// One OMEMO device of an account, for the devices screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmemoDevice {
    pub device_id: u32,
    /// What the person compares. `None` when the device's bundle couldn't be read.
    pub fingerprint: Option<Fingerprint>,
    /// `None` for a device we have never exchanged keys with yet: it gets blind trust (or needs
    /// a decision) on first use.
    pub trust: Option<DeviceTrust>,
    /// In the account's published device list now (inactive devices are only remembered).
    pub active: bool,
    /// Messages have been exchanged with it.
    pub has_session: bool,
    /// The OMEMO versions whose device lists name it now.
    pub versions: Vec<crate::omemo::OmemoVersion>,
}

/// What [`XmppAccount::check_server`](crate::XmppAccount::check_server) found at a domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerCheck {
    /// An XMPP server that signing in would accept.
    Ready(ServerFeatures),
    /// Something answered, but not as an XMPP server for the domain.
    NotXmpp,
    /// The server's certificate isn't valid for the domain.
    CertificateInvalid { message: String },
    /// The server doesn't offer what a secure sign-in needs (TLS, a SASL mechanism over it).
    Insecure { message: String },
    /// Nothing answered: no such domain, no server listening, or no network.
    Unreachable { message: String },
}

/// What a server offers before signing in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerFeatures {
    /// The server offers in-band registration (XEP-0077). Signing up may still need an
    /// invitation, or be refused: many servers offer the feature whatever their policy.
    pub can_register: bool,
}

/// A device that needs the person's decision before messages can be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndecidedDevice {
    pub jid: BareJid,
    pub device_id: u32,
    pub fingerprint: Fingerprint,
}

/// Why an encrypted message couldn't be sent. Nothing was sent in the clear instead.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EncryptionError {
    /// The recipient has published no OMEMO devices.
    #[error("{jid} has no OMEMO devices")]
    NoDevices { jid: BareJid },
    /// New devices need the person's decision (`trust_device`, `verify_device` or
    /// `distrust_device`) before anything is sent.
    #[error("{} device(s) need a decision", devices.len())]
    UndecidedDevices { devices: Vec<UndecidedDevice> },
    /// None of the recipient's devices can get the message: distrusted, no bundle, a bundle
    /// that doesn't verify, or a changed identity.
    #[error("none of the devices of {jid} can receive the message")]
    NoUsableDevices { jid: BareJid },
    /// The recipient's device list couldn't be read, so it's unknown whether they use OMEMO.
    #[error("the device list of {jid} couldn't be read")]
    DeviceListUnavailable { jid: BareJid },
    /// The conversation can't be encrypted (see [`EncryptionState::Unavailable`]).
    #[error("this conversation can't be encrypted")]
    NotPossible,
    /// The local OMEMO store failed. `message` is for logs.
    #[error("OMEMO engine: {message}")]
    Engine { message: String },
}

/// What a contact's clients support, from service discovery (XEP-0030, cached through entity
/// capabilities, XEP-0115). A feature counts when any online device has it; with nobody
/// online `known` is false and every flag is false.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PeerFeatures {
    pub known: bool,
    pub receipts: bool,
    pub markers: bool,
    pub corrections: bool,
    pub reactions: bool,
    pub retractions: bool,
    pub replies: bool,
    pub omemo: bool,
}

/// How far a download got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferProgress {
    pub bytes: u64,
    /// The size, when the server said.
    pub total: Option<u64>,
}
