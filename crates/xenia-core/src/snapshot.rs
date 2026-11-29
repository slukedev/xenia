//! The lists as they last looked, saved by the app so the next launch can draw them on the first
//! frame, before any account's stores open. Apps store the bytes; the core only reads and writes
//! the format, so every platform shares it.

use crate::{accounts::AccountLabel, models::ConversationSummary};

/// What the lists showed: every account and its conversations, in the accounts' order.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, uniffi::Record)]
pub struct ListSnapshot {
    pub accounts: Vec<SnapshotAccount>,
}

/// One account in a snapshot.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, uniffi::Record)]
pub struct SnapshotAccount {
    pub account: AccountLabel,
    /// The person's photo on the network, drawn before the account opens.
    pub avatar_url: Option<String>,
    pub conversations: Vec<ConversationSummary>,
    /// Matrix: the list's "verify this device" card was showing, so it's drawn in place from the
    /// start.
    pub needs_verification: bool,
}

/// Bumped when the records change shape, so an old snapshot is ignored rather than misread.
/// Version 4 holds every account; 3 and before held one, without an account ID.
const VERSION: u32 = 4;

#[derive(serde::Serialize, serde::Deserialize)]
struct Stored {
    version: u32,
    snapshot: ListSnapshot,
}

/// The snapshot as bytes to save.
#[uniffi::export]
pub fn encode_list_snapshot(snapshot: ListSnapshot) -> Vec<u8> {
    serde_json::to_vec(&Stored { version: VERSION, snapshot }).unwrap_or_default()
}

/// A saved snapshot, or nothing when it's missing, damaged or from another version.
#[uniffi::export]
pub fn decode_list_snapshot(bytes: Vec<u8>) -> Option<ListSnapshot> {
    let stored: Stored = serde_json::from_slice(&bytes).ok()?;
    (stored.version == VERSION).then_some(stored.snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::Body;
    use crate::ids::{AccountId, Network};
    use crate::models::{
        EncryptionProtocol, EncryptionState, NotificationMode, PreviewSender, RoomPreview, Scope, UnreadKind,
    };

    #[test]
    fn round_trips_and_rejects_junk() {
        let account_id = AccountId::parse("00000000-0000-4000-8000-000000000001").unwrap();
        let room = ConversationSummary {
            account_id: account_id.clone(),
            id: "!a:x".into(),
            version: 7,
            name: "Maya".into(),
            avatar_url: Some("mxc://x/a".into()),
            avatar_seed: "@maya:x".into(),
            dm_user_id: Some("@maya:x".into()),
            scope: Scope::Chats,
            is_direct: true,
            is_dm: true,
            encryption: EncryptionState::Encrypted { protocol: EncryptionProtocol::Megolm },
            is_pinned: true,
            pin_order: Some(0.5),
            is_low_priority: false,
            is_archived: true,
            is_invite: false,
            is_public: false,
            inviter_name: None,
            topic: None,
            alias: None,
            member_count: 2,
            unread_count: 1,
            mention_count: 0,
            is_marked_unread: false,
            is_muted: false,
            notification_mode: NotificationMode::AllMessages,
            has_own_notification_mode: false,
            is_unread: true,
            unread_kind: UnreadKind::Unread,
            pinned_event_ids: vec![],
            preview: RoomPreview::Message {
                sender: Some(PreviewSender::Other { first_name: "Maya".into() }),
                body: Body::Image { caption: Some("Sunset".into()) },
                mentions_me: false,
                is_own: false,
            },
            timestamp_ms: 1_700_000_000_000,
            draft: Some("See you".into()),
            last_send_state: None,
            renames_only_for_me: false,
            inviter_id: None,
            has_threads: false,
            join_failed: false,
        };
        let account = AccountLabel {
            id: account_id.clone(),
            network: Network::Matrix,
            title: "Work".into(),
            color: 3,
            symbol: String::new(),
            address: Some("@luke:x".into()),
            avatar_url: None,
        };
        let snapshot = ListSnapshot {
            accounts: vec![SnapshotAccount {
                account,
                avatar_url: None,
                conversations: vec![room],
                needs_verification: true,
            }],
        };
        assert_eq!(decode_list_snapshot(encode_list_snapshot(snapshot.clone())), Some(snapshot));
        assert_eq!(decode_list_snapshot(b"not json".to_vec()), None);
        assert_eq!(decode_list_snapshot(br#"{"version":0,"snapshot":{"account":null,"rooms":[]}}"#.to_vec()), None);
        // A single account's list from before accounts is drawn no more: it has no account ID.
        let v3 = br#"{"version":3,"snapshot":{"account":null,"rooms":[],"needs_verification":false}}"#;
        assert_eq!(decode_list_snapshot(v3.to_vec()), None);
    }
}
