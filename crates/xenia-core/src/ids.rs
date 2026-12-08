//! Who and where: the identities every record and action carries, so nothing is ever looked up
//! by a bare conversation ID that two accounts could share.

use serde::{Deserialize, Serialize};

/// One account on this device, for as long as it's here: a random UUID, never reused, that
/// stays the same through restarts, a server signing it out and signing in again.
///
/// Apps see it as a string; they never parse or build one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountId(String);

uniffi::custom_newtype!(AccountId, String);

impl AccountId {
    pub(crate) fn new_random() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    /// An ID that's safe to use in a secret store key and as a folder name: a UUID, lowercase,
    /// hyphenated. Anything else (from damaged storage, or another app) is refused.
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let id = uuid::Uuid::parse_str(raw.trim()).ok()?;
        Some(Self(id.hyphenated().to_string()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for AccountId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The messaging network an account belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum Network {
    Matrix,
    Xmpp,
}

/// A conversation in one account: every action on a conversation takes one, and every record
/// that names a conversation carries both halves.
///
/// `id` is the network's own: a Matrix room ID, or an XMPP address (a contact's bare JID for a
/// chat, a group's for a group chat).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Record)]
pub struct ConversationRef {
    pub account_id: AccountId,
    pub id: String,
}

impl ConversationRef {
    pub(crate) fn new(account_id: &AccountId, id: impl Into<String>) -> Self {
        Self { account_id: account_id.clone(), id: id.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_ids_are_canonical_uuids_only() {
        let id = AccountId::parse(" 6F9619FF-8B86-D011-B42D-00C04FC964FF ").expect("a UUID");
        assert_eq!(id.as_str(), "6f9619ff-8b86-d011-b42d-00c04fc964ff");
        assert!(AccountId::parse("../../etc").is_none());
        assert!(AccountId::parse("").is_none());
        assert_ne!(AccountId::new_random(), AccountId::new_random());
    }
}
