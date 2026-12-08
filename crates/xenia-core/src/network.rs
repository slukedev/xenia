//! The seam between the account layer (`Messenger`) and each network's engine.
//!
//! A network plugs in by implementing [`NetworkAccount`] for one signed-in account, and
//! [`TimelineEngine`] and [`SearchEngine`] for the conversations and searches it opens. The
//! engine reports through [`AccountEvents`]; everything the app sees is built from that. The
//! Matrix engine (`networks::matrix`) implements all of it today; the XMPP adapter
//! (`networks::xmpp`) will next.
//!
//! What a network can't do, it leaves to the trait's defaults, which refuse with
//! `XeniaError::Unsupported`, and says so in its `AccountCapabilities`, so the app never offers
//! it. Records crossing this seam are the same view-ready records the app gets.

use std::sync::Arc;

use async_trait::async_trait;

use crate::{
    encryption::EncryptionStatus,
    error::{Result, XeniaError},
    ids::{AccountId, Network},
    media::LinkPreview,
    mentions::MentionHit,
    models::{
        Account, ConnectionState, ConversationSummary, Member, NotificationMode, Person, RoomPowers, Scope,
        SessionState,
    },
    notifications::IncomingMessage,
    search::{MessageHit, SearchCoverage, SearchFilters},
    text::{ComposedMessage, EditableText},
    timeline::{Attachment, ReadReceipts, TimelineFocus, TimelineListener},
    verification::VerificationPeer,
};

/// What an account's network can do, so the app shows only what works there.
///
/// The shared actions (send, edit, delete, react, mark read, pin, archive...) are flags too,
/// since networks differ even there: an XMPP server without message archive search can't
/// search history, for one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, uniffi::Record)]
pub struct AccountCapabilities {
    // Conversations
    pub direct_chats: bool,
    pub groups: bool,
    /// Joining a group by its address.
    pub join_by_address: bool,
    pub invites: bool,
    /// Renaming a group and changing its topic.
    pub group_settings: bool,
    pub pins: bool,
    pub archive: bool,
    pub marked_unread: bool,
    /// Per-conversation notification modes (all, mentions only, mute).
    pub notification_modes: bool,
    pub drafts: bool,
    // Messages
    pub replies: bool,
    pub edits: bool,
    pub deletes: bool,
    pub reactions: bool,
    pub attachments: bool,
    pub forwarding: bool,
    pub message_pins: bool,
    pub reports: bool,
    pub permalinks: bool,
    pub read_receipts: bool,
    /// Who read a message, person by person.
    pub read_receipt_details: bool,
    pub typing: bool,
    pub link_previews: bool,
    pub mentions_list: bool,
    pub message_search: bool,
    /// Searching with filters but no words (walks the conversation's history).
    pub filtered_search: bool,
    // People and profile
    pub people_search: bool,
    pub blocking: bool,
    pub display_name: bool,
    pub profile_photo: bool,
    // Encryption
    /// The end-to-end encryption this network uses, if any.
    pub encryption: Option<crate::models::EncryptionProtocol>,
    /// Turning encryption on or off per conversation.
    pub encryption_toggle: bool,
    /// Listing and trusting the devices of the people in a conversation, by fingerprint.
    pub device_trust: bool,
    // Matrix only, through `Messenger::matrix`
    pub verification: bool,
    pub key_backup: bool,
    /// The account's signed-in devices, renamed and signed out from here.
    pub sessions: bool,
    pub public_directory: bool,
    pub threads: bool,
    pub polls: bool,
    pub notification_keywords: bool,
    /// matrix.to and matrix: links.
    pub matrix_links: bool,
    pub push: bool,
    /// The server can host new groups (XMPP: it has a group chat service), so New Group can say
    /// so before anything is sent.
    #[uniffi(default = true)]
    pub group_service_available: bool,
}

/// A device or key of someone in an encrypted conversation, for checking who can read it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EncryptionIdentity {
    /// Whose it is: a Matrix user ID or an XMPP address.
    pub owner: String,
    pub device_id: String,
    /// Grouped for reading aloud, like "1A2B 3C4D ...".
    pub fingerprint: String,
    pub trust: IdentityTrust,
    pub is_mine: bool,
    /// In the owner's published list now (an old device is only remembered).
    pub is_active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum IdentityTrust {
    /// Seen, not yet decided: encrypted to, as OMEMO's blind trust before verification does.
    Undecided,
    /// Checked by comparing fingerprints, or a scanned code.
    Verified,
    /// Refused: nothing is encrypted to it.
    Distrusted,
    /// New since I verified a device of its owner: nothing is encrypted to it, and sending fails
    /// with `XeniaError::UndecidedDevices`, until I accept it (`Undecided` or `Verified`) or
    /// refuse it (`Distrusted`). Shown as "New device".
    NeedsDecision,
}

/// What an engine reports about its account. Calls come from the engine's own tasks.
pub(crate) trait AccountEvents: Send + Sync {
    fn on_session_changed(&self, state: SessionState);
    fn on_account_changed(&self, account: Account);
    fn on_connection_changed(&self, state: ConnectionState);
    /// The account's whole list, in the network's order (newest activity first).
    fn on_rooms_changed(&self, rooms: Arc<Vec<ConversationSummary>>, is_loaded: bool);
    fn on_incoming_message(&self, message: IncomingMessage);
    /// Matrix: chat backup or this device's verification changed.
    fn on_encryption_changed(&self, status: EncryptionStatus);
    /// Matrix: someone asks to verify with this device.
    fn on_verification_request(&self, peer: VerificationPeer);
}

/// Where to search within one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SearchArea {
    /// Every conversation, or only chats or groups.
    Everywhere {
        kind: Option<Scope>,
    },
    Conversation {
        id: String,
    },
}

/// Where this device's pushes go, as one account registers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PushTarget {
    pub registration: crate::push::PushRegistration,
    /// Goes with every push, so the notification extension opens the right account.
    pub account_id: AccountId,
    /// The gateway sets the app's badge from this account's unread count: only when it's the
    /// only account, since the count is its alone.
    pub sets_badge: bool,
}

/// One signed-in account of one network. The account layer owns it for the account's life on
/// this device and never sees what's underneath.
#[async_trait]
pub(crate) trait NetworkAccount: Send + Sync {
    fn network(&self) -> Network;
    fn capabilities(&self) -> AccountCapabilities;

    // MARK: Session

    /// Signs in with credentials of this network (others are `Unsupported`), saving the session
    /// under the account's key and reporting `SignedIn`. Fails while already signed in.
    async fn sign_in(&self, credentials: crate::messenger::AccountCredentials) -> Result<()>;
    /// Comes back signed in from what's saved, reporting `SignedIn` or `SignedOut`.
    async fn restore(&self);
    /// Ends the session for good: on the server when it can be reached, and its secrets, stores
    /// and files here.
    async fn sign_out(&self);
    /// The app went to the background: stop syncing cleanly. Holds until `resume`.
    async fn pause(&self);
    async fn resume(&self);
    /// The device's network changed (Wi-Fi to cellular): reconnect now rather than on a timeout.
    async fn network_changed(&self) {}
    /// The app's "Send read receipts" changed (`DeviceSettings::public_receipts` has the new
    /// value). Networks that read it when they send receipts need nothing here.
    async fn receipts_changed(&self, _enabled: bool) {}
    /// What an extension handed to the app (the share outbox) goes out now, if this account
    /// is running and has anything there.
    async fn send_handed_off(&self) {}
    /// The latest list, in the network's order, for actions that read it.
    fn conversations(&self) -> Arc<Vec<ConversationSummary>>;
    /// Media and saved files this account keeps on the device, in bytes.
    async fn storage_bytes(&self) -> u64;
    /// The largest file the server takes, in bytes, when it says.
    async fn upload_limit(&self) -> Option<u64> {
        None
    }
    async fn clear_media_cache(&self) -> Result<()>;

    // MARK: Conversations

    async fn mark_read(&self, id: String) -> Result<()>;
    async fn set_marked_unread(&self, id: String, unread: bool) -> Result<()>;
    async fn set_pinned(&self, id: String, pinned: bool) -> Result<()>;
    async fn set_pin_order(&self, id: String, order: f64) -> Result<()>;
    async fn set_archived(&self, id: String, archived: bool) -> Result<()>;
    async fn set_notification_mode(&self, id: String, mode: NotificationMode) -> Result<()>;
    async fn leave(&self, id: String) -> Result<()>;
    async fn accept_invite(&self, id: String) -> Result<()>;
    async fn decline_invite(&self, id: String) -> Result<()>;
    /// Joins a group by its address. Returns its ID.
    async fn join(&self, address: String) -> Result<String>;
    /// The existing chat with someone, or a new one (encrypted where the network can). Returns
    /// its ID.
    async fn start_direct_chat(&self, user_id: String) -> Result<String>;
    /// A new private group with a name and people. Returns its ID.
    async fn create_group(&self, name: String, user_ids: Vec<String>) -> Result<String>;
    async fn invite(&self, id: String, user_ids: Vec<String>) -> Result<()>;
    async fn set_name(&self, id: String, name: String) -> Result<()>;
    async fn set_topic(&self, id: String, topic: String) -> Result<()>;
    async fn members(&self, id: String) -> Result<Vec<Member>>;
    /// Joined and invited members as this device already knows them, without asking the
    /// server; `None` when it doesn't know them yet.
    async fn known_members(&self, _id: String) -> Option<Vec<Member>> {
        None
    }
    /// What I may change in the room; `None` where the network has no such rules.
    async fn my_powers(&self, _id: String) -> Option<RoomPowers> {
        None
    }
    async fn load_draft(&self, id: String, thread_root: Option<String>) -> Option<String>;
    async fn save_draft(&self, id: String, thread_root: Option<String>, text: String);
    /// Sends without opening the conversation (a reply from a notification).
    async fn send_message(&self, id: String, message: ComposedMessage) -> Result<()>;
    async fn timeline(
        &self,
        id: String,
        focus: TimelineFocus,
        listener: Arc<dyn TimelineListener>,
    ) -> Result<Arc<dyn TimelineEngine>>;
    async fn search(&self, query: String, area: SearchArea, filters: SearchFilters) -> Result<Arc<dyn SearchEngine>>;
    async fn mentions(&self, _id: String, _limit: u32) -> Result<Vec<MentionHit>> {
        Err(XeniaError::Unsupported)
    }
    /// Turns end-to-end encryption on or off for one conversation (XMPP's OMEMO). Matrix
    /// encryption can't be turned off, so it doesn't offer this.
    async fn set_encryption(&self, _id: String, _enabled: bool) -> Result<()> {
        Err(XeniaError::Unsupported)
    }
    /// The devices and keys that can read a conversation, mine included.
    async fn encryption_identities(&self, _id: String) -> Result<Vec<EncryptionIdentity>> {
        Err(XeniaError::Unsupported)
    }
    async fn set_identity_trust(&self, _owner: String, _device_id: String, _trust: IdentityTrust) -> Result<()> {
        Err(XeniaError::Unsupported)
    }

    // MARK: Links

    /// Acts on a scanned or pasted link with this account: adds the contact a code names (with
    /// its invitation, so they don't have to approve), opens a chat or joins a group. Returns
    /// the conversation.
    async fn open_link(&self, _link: String) -> Result<String> {
        Err(XeniaError::Unsupported)
    }
    /// My contact link, for a QR code others scan.
    async fn contact_link(&self) -> Result<String> {
        Err(XeniaError::Unsupported)
    }

    // MARK: People and profile

    async fn search_people(&self, query: String) -> Result<Vec<Person>>;
    async fn profile(&self, user_id: String) -> Result<Person>;
    async fn set_display_name(&self, name: String) -> Result<()>;
    async fn set_avatar(&self, data: Vec<u8>, mimetype: String) -> Result<()>;
    async fn remove_avatar(&self) -> Result<()>;
    async fn blocked_people(&self) -> Result<Vec<Person>>;
    /// The people blocked, as this device last heard: quick, and never asks the server.
    async fn blocked_user_ids(&self) -> Vec<String>;
    async fn block(&self, user_id: String) -> Result<()>;
    async fn unblock(&self, user_id: String) -> Result<()>;

    // MARK: Media

    async fn load_avatar(&self, url: String, size_px: u32) -> Result<Vec<u8>>;
    /// `force`: the person asked for it, so it loads even when it wouldn't by itself.
    async fn load_thumbnail(&self, source: String, width_px: u32, height_px: u32, force: bool) -> Result<Vec<u8>>;
    async fn load_media(&self, source: String) -> Result<Vec<u8>>;
    async fn save_media(&self, source: String, filename: String) -> Result<String>;
    async fn link_preview(&self, _url: String) -> Result<Option<LinkPreview>> {
        Ok(None)
    }

    // MARK: Push

    async fn register_push(&self, target: PushTarget) -> Result<()>;
    async fn unregister_push(&self, push_key: String, app_id: String) -> Result<()>;

    /// The Matrix engine underneath, for what only Matrix has. `None` for other networks.
    fn matrix(&self) -> Option<Arc<crate::client::MatrixAccount>> {
        None
    }
}

/// One open conversation (or thread) of one account. Rows go to the `TimelineListener` it was
/// opened with; row IDs name messages in every call.
#[async_trait]
pub(crate) trait TimelineEngine: Send + Sync {
    async fn load_older(&self);
    async fn load_newer(&self);
    async fn send(&self, message: ComposedMessage, reply_to: Option<String>) -> Result<()>;
    async fn edit(&self, row_id: String, message: ComposedMessage) -> Result<()>;
    async fn delete(&self, row_id: String) -> Result<()>;
    async fn toggle_reaction(&self, row_id: String, key: String) -> Result<()>;
    async fn retry(&self, row_id: String) -> Result<()>;
    async fn set_pinned(&self, row_id: String, pinned: bool) -> Result<()>;
    async fn set_typing(&self, typing: bool);
    async fn mark_read(&self);
    async fn send_attachment(&self, attachment: Attachment, reply_to: Option<String>) -> Result<()>;
    /// Copies a message into another conversation of the same account.
    async fn forward(&self, row_id: String, to_id: String) -> Result<()>;
    async fn report(&self, _row_id: String, _reason: Option<String>) -> Result<()> {
        Err(XeniaError::Unsupported)
    }
    async fn read_receipts(&self, _row_id: String) -> Result<ReadReceipts> {
        Err(XeniaError::Unsupported)
    }
    async fn permalink(&self, _row_id: String) -> Result<String> {
        Err(XeniaError::Unsupported)
    }
    async fn vote(&self, _row_id: String, _answer_ids: Vec<String>) -> Result<()> {
        Err(XeniaError::Unsupported)
    }
    async fn end_poll(&self, _row_id: String) -> Result<()> {
        Err(XeniaError::Unsupported)
    }
    async fn create_poll(
        &self,
        _question: String,
        _answers: Vec<String>,
        _max_selections: u32,
        _is_disclosed: bool,
    ) -> Result<()> {
        Err(XeniaError::Unsupported)
    }
    fn editable_text(&self, row_id: String) -> Option<EditableText>;
    fn expand_notes(&self, group_id: String);
}

/// One account's part of a message search.
#[async_trait]
pub(crate) trait SearchEngine: Send + Sync {
    /// The next batch, or `None` when there are no more.
    async fn next_batch(&self) -> Result<Option<Vec<MessageHit>>>;
    fn cancel(&self);
    async fn coverage(&self) -> SearchCoverage;
}
