//! The XMPP network's place, for the adapter over `xenia-xmpp` that comes next.
//!
//! The adapter implements `NetworkAccount` the way `networks::matrix` does, mapping:
//!
//! - Session: `restore` connects with the saved credentials (`xenia.session.v1.<id>`, its own
//!   JSON), `pause`, `resume` and `network_changed` drive stream management (resumption where
//!   the server offers it), connection changes go to `AccountEvents::on_connection_changed`.
//! - Conversations: the roster's contacts and the bookmarked group chats (MUC) are the list, one
//!   `ConversationSummary` each, with `id` the bare JID; pins and archive are bookmarks'
//!   extensions; `start_direct_chat` adds to the roster, `create_group` creates a MUC room,
//!   `join` joins one by address, `invite` sends mediated invitations.
//! - Messages: MAM pages are the timeline's history, carbons bring my other devices' messages,
//!   receipts and chat markers mark read, chat states are typing, corrections edit, retraction
//!   deletes, reactions and replies map one to one, HTTP upload sends attachments.
//! - Profile: vCard avatars and nicknames; blocking is the blocking command.
//! - Push: XEP-0357 to the same gateway, carrying the account's ID like Matrix pushers.
//! - Encryption: OMEMO 0.3 (`xenia-omemo`), on by default in chats. Each conversation's state
//!   goes in `ConversationSummary::encryption` and `TimelineUpdate::encryption` (`Encrypted
//!   { protocol: Omemo }`, `NotEncrypted`, or `Unavailable` when the contact has no devices);
//!   `set_encryption`, `encryption_identities` and `set_identity_trust` are the device lists and
//!   fingerprints.
//! - Signing up: in-band registration and invitation (preauth) URIs, through a
//!   `Messenger::add_account` credential of their own, with `RegistrationClosed`,
//!   `UsernameTaken`, `WeakPassword` and `InviteInvalid` for what can go wrong.
//!
//! Until then, adding an XMPP account says `XeniaError::Unsupported`.

use crate::{models::EncryptionProtocol, network::AccountCapabilities};

/// What the XMPP adapter will offer, for the app to plan its screens around. Not reported for
/// any account until the adapter lands.
#[allow(dead_code)]
pub(crate) const CAPABILITIES: AccountCapabilities = AccountCapabilities {
    direct_chats: true,
    groups: true,
    join_by_address: true,
    invites: true,
    group_settings: true,
    pins: true,
    archive: true,
    marked_unread: false,
    notification_modes: true,
    drafts: true,
    replies: true,
    edits: true,
    deletes: true,
    reactions: true,
    attachments: true,
    forwarding: true,
    message_pins: false,
    reports: false,
    permalinks: false,
    read_receipts: true,
    read_receipt_details: false,
    typing: true,
    link_previews: false,
    mentions_list: false,
    message_search: true,
    filtered_search: false,
    people_search: false,
    blocking: true,
    display_name: true,
    profile_photo: true,
    encryption: Some(EncryptionProtocol::Omemo),
    encryption_toggle: true,
    device_trust: true,
    verification: false,
    key_backup: false,
    sessions: false,
    public_directory: false,
    threads: false,
    polls: false,
    notification_keywords: false,
    matrix_links: false,
    push: true,
};
