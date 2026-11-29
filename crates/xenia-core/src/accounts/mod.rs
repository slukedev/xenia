//! The accounts on this device: who they are (the registry), how the one session from before
//! accounts becomes the first of them (the migration), and the records the app draws them with.
//!
//! The registry lives in the platform's secret store under `xenia.accounts.v1`, where the app and
//! its extensions all read it; each account's session secret has its own key
//! (`xenia.session.v1.<account id>`). A copy of the registry, without secrets, is kept in the data
//! folder to rebuild it from if the secret store's copy is ever damaged.

pub(crate) mod migration;
pub(crate) mod registry;

use std::sync::Arc;

use crate::{
    ids::{AccountId, Network},
    models::{ConnectionState, SignOutReason},
    network::AccountCapabilities,
    platform::SecretStore,
    session::{LEGACY_SESSION_KEY, StoredSession, session_key},
};

pub(crate) use self::registry::{AccountRecord, Registry};

/// How an account looks wherever it's named: a tab, a badge on an avatar, a share target.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Record)]
pub struct AccountLabel {
    pub id: AccountId,
    pub network: Network,
    /// What to call it: the name the person gave it, else their name on the network, else the
    /// address. Empty only while an address isn't known yet.
    pub title: String,
    /// Into the app's palette of `AVATAR_COLOR_COUNT` colors.
    pub color: u32,
    /// The app's own symbol name; empty means the network's default.
    pub symbol: String,
    /// "@luke:example.org", "luke@example.org", once known.
    pub address: Option<String>,
    /// The account's own photo, as last seen: load it with the account's `load_avatar`.
    #[uniffi(default = None)]
    pub avatar_url: Option<String>,
}

/// What the person chooses about an account: how it's named and drawn.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountAppearance {
    /// Empty: the account goes by the person's name on the network, or its address.
    pub name: String,
    pub color: u32,
    /// The app's own symbol name; empty means the network's default.
    pub symbol: String,
}

/// Where an account's session stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AccountState {
    /// Opening what's saved, at launch.
    Restoring,
    SignedIn,
    /// Not signed in. `reason` says why it ended by itself; the account stays listed so the
    /// person can sign in again (`Messenger::sign_in_again`) or remove it.
    SignedOut {
        reason: Option<SignOutReason>,
    },
}

/// An account, everything the app shows about it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountInfo {
    pub id: AccountId,
    pub network: Network,
    /// The name the person gave it; empty when they didn't (see `title`).
    pub name: String,
    /// What to call it: `name`, else `display_name`, else `address`.
    pub title: String,
    pub color: u32,
    pub symbol: String,
    /// The category it's in (see `OrganizeSettings`), if any.
    pub category_id: Option<String>,
    /// "@luke:example.org", "luke@example.org", once known.
    pub address: Option<String>,
    /// The server, like "https://matrix.example.org" or "example.org".
    pub server: Option<String>,
    /// The person's own name on the network.
    pub display_name: Option<String>,
    /// Load with `Messenger::load_avatar` for this account.
    pub avatar_url: Option<String>,
    /// Matrix: this device's ID in the account's sessions.
    pub device_id: Option<String>,
    pub state: AccountState,
    pub connection: ConnectionState,
    pub capabilities: AccountCapabilities,
}

impl AccountInfo {
    pub fn label(&self) -> AccountLabel {
        AccountLabel {
            id: self.id.clone(),
            network: self.network,
            title: self.title.clone(),
            color: self.color,
            symbol: self.symbol.clone(),
            address: self.address.clone(),
            avatar_url: self.avatar_url.clone(),
        }
    }
}

/// What to call an account: the chosen name, else the person's name, else the address.
pub(crate) fn title(name: &str, display_name: Option<&str>, address: Option<&str>) -> String {
    [Some(name), display_name, address]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|n| !n.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// The accounts saved on this device, in the app's order, for the extensions: read only, and
/// never written, since only the app migrates or repairs the registry. Before the app has run
/// the migration, the one session from before accounts shows as the account it will become.
#[uniffi::export]
pub fn saved_accounts(secrets: Arc<dyn SecretStore>) -> Vec<AccountLabel> {
    let registry = Registry::read(secrets.as_ref());
    let mut labels: Vec<AccountLabel> =
        registry.accounts().iter().filter(|r| !r.pending).map(AccountRecord::label).collect();
    if let Some(legacy) = migration::legacy_record(secrets.as_ref())
        && !labels.iter().any(|l| l.id == legacy.id)
    {
        labels.insert(0, legacy.label());
    }
    labels
}

/// An account's saved Matrix session: under its own key, or under the key from before accounts
/// while the migration hasn't moved it yet.
pub(crate) fn saved_session(secrets: &dyn SecretStore, account: &AccountId) -> Option<StoredSession> {
    if let Some(raw) = secrets.load(session_key(account)) {
        return serde_json::from_str(&raw).ok();
    }
    let legacy: StoredSession = serde_json::from_str(&secrets.load(LEGACY_SESSION_KEY.to_owned())?).ok()?;
    (migration::legacy_account_id(&legacy) == Some(account.clone())).then_some(legacy)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{collections::HashMap, sync::Mutex};

    use super::*;
    use crate::sync::MutexExt;

    /// A secret store in memory. `writable` off makes every save fail and every delete do
    /// nothing, as a process stopped halfway would leave things.
    #[derive(Default)]
    pub(crate) struct Secrets {
        pub values: Mutex<HashMap<String, String>>,
        pub refuse_writes_after: Mutex<Option<usize>>,
        pub writes: Mutex<usize>,
    }

    impl Secrets {
        pub(crate) fn with(values: &[(&str, &str)]) -> Arc<Self> {
            let secrets = Self::default();
            for (key, value) in values {
                secrets.values.locked().insert((*key).to_owned(), (*value).to_owned());
            }
            Arc::new(secrets)
        }

        pub(crate) fn get(&self, key: &str) -> Option<String> {
            self.values.locked().get(key).cloned()
        }

        pub(crate) fn keys(&self) -> Vec<String> {
            let mut keys: Vec<String> = self.values.locked().keys().cloned().collect();
            keys.sort();
            keys
        }

        /// Writes from now on fail after `n` more succeed (a crash after the n-th write).
        pub(crate) fn crash_after(&self, n: usize) {
            *self.writes.locked() = 0;
            *self.refuse_writes_after.locked() = Some(n);
        }

        pub(crate) fn recover(&self) {
            *self.refuse_writes_after.locked() = None;
        }

        fn may_write(&self) -> bool {
            let limit = *self.refuse_writes_after.locked();
            let mut writes = self.writes.locked();
            match limit {
                Some(limit) if *writes >= limit => false,
                _ => {
                    *writes += 1;
                    true
                }
            }
        }
    }

    impl SecretStore for Secrets {
        fn load(&self, key: String) -> Option<String> {
            self.get(&key)
        }
        fn save(&self, key: String, value: String) -> bool {
            if !self.may_write() {
                return false;
            }
            self.values.locked().insert(key, value);
            true
        }
        fn delete(&self, key: String) {
            if self.may_write() {
                self.values.locked().remove(&key);
            }
        }
    }

    #[test]
    fn titles_fall_back_from_name_to_display_name_to_address() {
        assert_eq!(title(" Work ", Some("Luke"), Some("@luke:x")), "Work");
        assert_eq!(title("  ", Some("Luke"), Some("@luke:x")), "Luke");
        assert_eq!(title("", Some(" "), Some("@luke:x")), "@luke:x");
        assert_eq!(title("", None, None), "");
    }
}
