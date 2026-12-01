//! What each account's engine reports, turned into what the app is told.

use std::sync::{Arc, Weak};

use super::Messenger;
use crate::{
    accounts::AccountState,
    encryption::EncryptionStatus,
    ids::AccountId,
    models::{Account, ConnectionState, ConversationSummary, SessionState},
    network::AccountEvents,
    notifications::IncomingMessage,
    sync::RwLockExt,
    verification::VerificationPeer,
};

/// One account's reports, tagged with the account. Holds the Messenger weakly: an engine can
/// outlive it by a moment while its tasks stop.
pub(crate) struct Sink {
    pub account_id: AccountId,
    pub messenger: Weak<Messenger>,
}

impl Sink {
    fn messenger(&self) -> Option<Arc<Messenger>> {
        self.messenger.upgrade()
    }
}

impl AccountEvents for Sink {
    fn on_session_changed(&self, state: SessionState) {
        let Some(messenger) = self.messenger() else { return };
        messenger.session_changed(&self.account_id, state);
    }

    fn on_account_changed(&self, account: Account) {
        let Some(messenger) = self.messenger() else { return };
        messenger.profile_changed(&self.account_id, account);
    }

    fn on_connection_changed(&self, state: ConnectionState) {
        let Some(messenger) = self.messenger() else { return };
        let changed = {
            let mut slots = messenger.slots.write_now();
            match slots.iter_mut().find(|s| s.record.id == self.account_id) {
                Some(slot) if slot.connection != state => {
                    slot.connection = state;
                    true
                }
                _ => false,
            }
        };
        if changed {
            messenger.publish_accounts();
        }
    }

    fn on_rooms_changed(&self, rooms: Arc<Vec<ConversationSummary>>, is_loaded: bool) {
        let Some(messenger) = self.messenger() else { return };
        messenger.lists.update(&self.account_id, rooms, is_loaded);
    }

    fn on_incoming_message(&self, message: IncomingMessage) {
        let Some(messenger) = self.messenger() else { return };
        messenger.listener.on_incoming_message(message);
    }

    fn on_encryption_changed(&self, status: EncryptionStatus) {
        let Some(messenger) = self.messenger() else { return };
        messenger.listener.on_encryption_changed(self.account_id.clone(), status);
    }

    fn on_verification_request(&self, peer: VerificationPeer) {
        let Some(messenger) = self.messenger() else { return };
        messenger.listener.on_verification_request(self.account_id.clone(), peer);
    }
}

impl Messenger {
    fn session_changed(self: &Arc<Self>, id: &AccountId, state: SessionState) {
        let (signed_in, signed_out, record_changed) = {
            let mut slots = self.slots.write_now();
            let Some(slot) = slots.iter_mut().find(|s| s.record.id == *id) else { return };
            match state {
                SessionState::Restoring => {
                    slot.state = AccountState::Restoring;
                    (false, false, false)
                }
                SessionState::SignedIn { account } => {
                    slot.state = AccountState::SignedIn;
                    let changed = remember(&mut slot.record, &account);
                    slot.profile = Some(account);
                    (true, false, changed)
                }
                SessionState::SignedOut { reason } => {
                    slot.state = AccountState::SignedOut { reason };
                    slot.profile = None;
                    slot.connection = ConnectionState::Offline;
                    (false, true, false)
                }
            }
        };
        if signed_out {
            self.lists.clear(id);
        }
        if record_changed {
            self.save_registry_soon();
        }
        if signed_in || signed_out {
            self.refresh_push();
        }
        self.publish_accounts();
    }

    fn profile_changed(self: &Arc<Self>, id: &AccountId, account: Account) {
        let record_changed = {
            let mut slots = self.slots.write_now();
            let Some(slot) = slots.iter_mut().find(|s| s.record.id == *id) else { return };
            let changed = remember(&mut slot.record, &account);
            slot.profile = Some(account);
            changed
        };
        if record_changed {
            self.save_registry_soon();
        }
        self.publish_accounts();
    }

    fn save_registry_soon(self: &Arc<Self>) {
        let me = Arc::clone(self);
        crate::runtime::spawn(async move { me.save_registry().await });
    }
}

/// Keeps what labels need before the account opens (its address, server and name) in its
/// record. Returns whether anything changed.
fn remember(record: &mut crate::accounts::AccountRecord, account: &Account) -> bool {
    let address = Some(account.user_id.clone()).filter(|a| !a.is_empty());
    let server = Some(account.homeserver.clone()).filter(|s| !s.is_empty());
    let name = account.display_name.clone().filter(|n| !n.trim().is_empty());
    let before =
        (record.address.clone(), record.server.clone(), record.display_name.clone(), record.avatar_url.clone());
    record.avatar_url = account.avatar_url.clone();
    if address.is_some() {
        record.address = address;
    }
    if server.is_some() {
        record.server = server;
    }
    if name.is_some() {
        record.display_name = name;
    }
    before != (record.address.clone(), record.server.clone(), record.display_name.clone(), record.avatar_url.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{accounts::AccountRecord, ids::Network};

    fn account(avatar: Option<&str>) -> Account {
        Account {
            user_id: "@luke:x".into(),
            display_name: Some("Luke".into()),
            avatar_url: avatar.map(str::to_owned),
            device_id: "D".into(),
            homeserver: "https://x".into(),
        }
    }

    #[test]
    fn the_extensions_label_carries_the_accounts_photo_and_loses_it_when_removed() {
        let mut record = AccountRecord::new(AccountId::new_random(), Network::Matrix);
        assert!(remember(&mut record, &account(Some("mxc://x/me"))));
        assert_eq!(record.label().avatar_url.as_deref(), Some("mxc://x/me"));
        assert!(remember(&mut record, &account(None)), "removed");
        assert_eq!(record.label().avatar_url, None);
        assert!(!remember(&mut record, &account(None)), "nothing new");
    }
}
