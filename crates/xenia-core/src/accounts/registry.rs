//! The list of accounts on this device, in the order the app shows them.
//!
//! Its home is the secret store (`xenia.accounts.v1`), which the extensions read too. A copy in
//! the data folder (`accounts.json`, nothing secret in it) is what a damaged or lost secret-store
//! copy is rebuilt from: an account comes back from the copy only if its session secret is still
//! there, so a rebuild never invents an account that can't sign in.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::warn;

use super::{AccountLabel, title};
use crate::{
    ids::{AccountId, Network},
    platform::SecretStore,
    session::session_key,
};

/// The key the registry is saved under in the secret store.
pub(crate) const REGISTRY_KEY: &str = "xenia.accounts.v1";
/// Bumped when a record changes in a way an older build would misread.
const VERSION: u32 = 1;
const BACKUP_FILE: &str = "accounts.json";

/// One account as the registry keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AccountRecord {
    pub id: AccountId,
    pub network: Network,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: u32,
    #[serde(default)]
    pub symbol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The person's name on the network, for labels drawn before the account opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// The account's photo, for labels drawn before the account opens (the extensions').
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub added_at_ms: i64,
    /// Being added: its first sign-in hasn't finished. One still pending at launch never
    /// finished, and goes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
}

impl AccountRecord {
    pub(crate) fn new(id: AccountId, network: Network) -> Self {
        Self {
            color: crate::text::avatar_color_index(id.as_str()),
            id,
            network,
            name: String::new(),
            symbol: String::new(),
            category_id: None,
            address: None,
            server: None,
            display_name: None,
            avatar_url: None,
            added_at_ms: chrono::Utc::now().timestamp_millis(),
            pending: false,
        }
    }

    pub(crate) fn title(&self) -> String {
        title(&self.name, self.display_name.as_deref(), self.address.as_deref())
    }

    pub(crate) fn label(&self) -> AccountLabel {
        AccountLabel {
            id: self.id.clone(),
            network: self.network,
            title: self.title(),
            color: self.color,
            symbol: self.symbol.clone(),
            address: self.address.clone(),
            avatar_url: self.avatar_url.clone(),
        }
    }
}

#[derive(Serialize)]
struct Stored {
    version: u32,
    accounts: Vec<serde_json::Value>,
}

/// How a stored copy read.
#[derive(Debug, PartialEq)]
pub(crate) enum Decoded {
    Missing,
    Clean(Registry),
    /// Partly unreadable: what could be read.
    Damaged(Registry),
}

/// The accounts, in order. IDs are unique.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Registry {
    accounts: Vec<AccountRecord>,
    /// Accounts this build can't read (a network or field from a newer build, after going back
    /// to an older one): kept as they were, so the newer build finds them again.
    others: Vec<serde_json::Value>,
}

impl Registry {
    pub(crate) fn accounts(&self) -> &[AccountRecord] {
        &self.accounts
    }

    pub(crate) fn get(&self, id: &AccountId) -> Option<&AccountRecord> {
        self.accounts.iter().find(|a| a.id == *id)
    }

    #[cfg(test)]
    pub(crate) fn get_mut(&mut self, id: &AccountId) -> Option<&mut AccountRecord> {
        self.accounts.iter_mut().find(|a| a.id == *id)
    }

    pub(crate) fn contains(&self, id: &AccountId) -> bool {
        self.get(id).is_some() || self.others.iter().any(|other| other_id(other).as_ref() == Some(id))
    }

    /// Entries kept for a newer build.
    pub(crate) fn others(&self) -> &[serde_json::Value] {
        &self.others
    }

    /// Keeps an entry this build can't read, unless its ID is taken.
    pub(crate) fn keep_other(&mut self, other: serde_json::Value) -> bool {
        match other_id(&other) {
            Some(id) if !self.contains(&id) => {
                self.others.push(other);
                true
            }
            _ => false,
        }
    }

    /// Adds an account at `index` (clamped), unless one with its ID is already there.
    pub(crate) fn insert(&mut self, index: usize, record: AccountRecord) -> bool {
        if self.contains(&record.id) {
            return false;
        }
        let index = index.min(self.accounts.len());
        self.accounts.insert(index, record);
        true
    }

    pub(crate) fn push(&mut self, record: AccountRecord) -> bool {
        self.insert(usize::MAX, record)
    }

    /// Puts the accounts in `ids`' order. Accounts it leaves out keep their places after those
    /// it names; IDs it names that aren't here are ignored.
    pub(crate) fn reorder(&mut self, ids: &[AccountId]) {
        let mut rest = std::mem::take(&mut self.accounts);
        let mut ordered = Vec::with_capacity(rest.len());
        for id in ids {
            if let Some(index) = rest.iter().position(|a| a.id == *id) {
                ordered.push(rest.remove(index));
            }
        }
        ordered.extend(rest);
        self.accounts = ordered;
    }

    pub(crate) fn encode(&self) -> String {
        let accounts = self
            .accounts
            .iter()
            .filter_map(|record| serde_json::to_value(record).ok())
            .chain(self.others.iter().cloned())
            .collect();
        serde_json::to_string(&Stored { version: VERSION, accounts }).unwrap_or_default()
    }

    /// Reads a stored copy, keeping every account that reads cleanly even when others don't.
    pub(crate) fn decode(raw: Option<&str>) -> Decoded {
        let Some(raw) = raw else { return Decoded::Missing };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            return Decoded::Damaged(Registry::default());
        };
        let version = value.get("version").and_then(serde_json::Value::as_u64);
        let Some(items) = value.get("accounts").and_then(serde_json::Value::as_array) else {
            return Decoded::Damaged(Registry::default());
        };
        // A newer build's registry is read for what this build knows of it; anything else
        // without a version isn't one.
        let mut damaged = version.is_none();
        let mut registry = Registry::default();
        for item in items {
            match serde_json::from_value::<AccountRecord>(item.clone()) {
                Ok(mut record) => match AccountId::parse(record.id.as_str()) {
                    Some(id) => {
                        record.id = id;
                        damaged |= !registry.push(record);
                    }
                    None => damaged = true,
                },
                // Readable as an account, just not by this build: kept for the one that wrote it.
                Err(_) if other_id(item).is_some() => damaged |= !registry.keep_other(item.clone()),
                Err(_) => damaged = true,
            }
        }
        if damaged { Decoded::Damaged(registry) } else { Decoded::Clean(registry) }
    }

    /// The registry as the secret store holds it, without repairs: for the extensions, which
    /// only read.
    pub(crate) fn read(secrets: &dyn SecretStore) -> Registry {
        match Self::decode(secrets.load(REGISTRY_KEY.to_owned()).as_deref()) {
            Decoded::Missing => Registry::default(),
            Decoded::Clean(registry) | Decoded::Damaged(registry) => registry,
        }
    }

    /// The registry for the app, repaired from the data folder's copy when the secret store's is
    /// damaged or gone. Blocking (it reads a file).
    pub(crate) fn load(secrets: &dyn SecretStore, data_dir: &str) -> Registry {
        let backup_path = backup_path(data_dir);
        let backup_raw = crate::files::read(&backup_path).and_then(|bytes| String::from_utf8(bytes).ok());
        let backup = Self::decode(backup_raw.as_deref());
        let main = Self::decode(secrets.load(REGISTRY_KEY.to_owned()).as_deref());
        let (registry, repaired) = match main {
            Decoded::Clean(registry) => {
                if backup != Decoded::Clean(registry.clone()) {
                    write_backup(&backup_path, &registry);
                }
                return registry;
            }
            Decoded::Missing => (Self::rebuild(Registry::default(), backup, secrets), false),
            Decoded::Damaged(survivors) => {
                warn!("The account list was damaged; rebuilding it");
                (Self::rebuild(survivors, backup, secrets), true)
            }
        };
        // Missing with nothing to bring back is a first launch (or a secret store that can't be
        // read yet): nothing is written over it.
        if repaired || !registry.accounts.is_empty() {
            registry.save(secrets, data_dir);
        }
        registry
    }

    /// What survived, plus the accounts the backup knows whose sessions are still saved, in the
    /// backup's order.
    fn rebuild(survivors: Registry, backup: Decoded, secrets: &dyn SecretStore) -> Registry {
        let backup = match backup {
            Decoded::Clean(registry) | Decoded::Damaged(registry) => registry,
            Decoded::Missing => Registry::default(),
        };
        let mut rebuilt = Registry::default();
        for record in backup.accounts {
            let survivor = survivors.get(&record.id).cloned();
            let has_session = secrets.load(session_key(&record.id)).is_some();
            match survivor {
                Some(survivor) => {
                    rebuilt.push(survivor);
                }
                None if has_session && !record.pending => {
                    rebuilt.push(record);
                }
                None => {}
            }
        }
        for record in survivors.accounts {
            rebuilt.push(record);
        }
        for other in survivors.others.into_iter().chain(backup.others) {
            rebuilt.keep_other(other);
        }
        rebuilt
    }

    /// Saves to the secret store, then the data folder's copy. Returns whether the secret store
    /// took it. Blocking (it writes a file).
    pub(crate) fn save(&self, secrets: &dyn SecretStore, data_dir: &str) -> bool {
        let saved = secrets.save(REGISTRY_KEY.to_owned(), self.encode());
        if !saved {
            warn!("The account list couldn't be saved");
        }
        write_backup(&backup_path(data_dir), self);
        saved
    }
}

/// The ID of an entry this build can't read, if it has one at all.
fn other_id(entry: &serde_json::Value) -> Option<AccountId> {
    entry.get("id").and_then(serde_json::Value::as_str).and_then(AccountId::parse)
}

fn backup_path(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join(BACKUP_FILE)
}

fn write_backup(path: &Path, registry: &Registry) {
    if let Err(error) = crate::files::write_atomic(path, registry.encode().as_bytes()) {
        warn!("Couldn't keep a copy of the account list: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::tests::Secrets;

    fn id(n: u8) -> AccountId {
        AccountId::parse(&format!("00000000-0000-4000-8000-0000000000{n:02}")).expect("a UUID")
    }

    fn record(n: u8) -> AccountRecord {
        let mut record = AccountRecord::new(id(n), Network::Matrix);
        record.added_at_ms = 1_700_000_000_000;
        record.address = Some(format!("@user{n}:x"));
        record
    }

    fn registry(ns: &[u8]) -> Registry {
        let mut registry = Registry::default();
        for n in ns {
            registry.push(record(*n));
        }
        registry
    }

    fn ids(registry: &Registry) -> Vec<AccountId> {
        registry.accounts().iter().map(|a| a.id.clone()).collect()
    }

    fn with_session(secrets: &Secrets, n: u8) {
        secrets.values.lock().unwrap().insert(session_key(&id(n)), "{}".into());
    }

    #[test]
    fn round_trips_in_order() {
        let registry = registry(&[2, 1, 3]);
        assert_eq!(Registry::decode(Some(&registry.encode())), Decoded::Clean(registry));
    }

    #[test]
    fn ids_stay_unique() {
        let mut registry = registry(&[1]);
        assert!(!registry.push(record(1)));
        assert!(registry.insert(0, record(2)));
        assert_eq!(ids(&registry), [id(2), id(1)]);
    }

    #[test]
    fn reordering_keeps_accounts_it_leaves_out() {
        let mut registry = registry(&[1, 2, 3]);
        registry.reorder(&[id(3), id(9), id(1)]);
        assert_eq!(ids(&registry), [id(3), id(1), id(2)]);
    }

    #[test]
    fn a_damaged_entry_costs_only_itself() {
        let raw = format!(
            r#"{{"version":1,"accounts":[{},{{"id":"../../x","network":"matrix"}},{{"network":"carrier-pigeon"}},{}]}}"#,
            serde_json::to_string(&record(1)).unwrap(),
            serde_json::to_string(&record(2)).unwrap(),
        );
        assert_eq!(Registry::decode(Some(&raw)), Decoded::Damaged(registry(&[1, 2])));
        assert_eq!(Registry::decode(Some("not json")), Decoded::Damaged(Registry::default()));
        assert_eq!(Registry::decode(Some(r#"{"version":1}"#)), Decoded::Damaged(Registry::default()));
        assert_eq!(Registry::decode(None), Decoded::Missing);
    }

    #[test]
    fn accounts_only_a_newer_build_can_read_are_kept_for_it() {
        let future = serde_json::json!({ "id": id(7).as_str(), "network": "carrier-pigeon", "name": "Coop" });
        let raw = format!(r#"{{"version":2,"accounts":[{},{}]}}"#, serde_json::to_string(&record(1)).unwrap(), future);
        let Decoded::Clean(mut registry) = Registry::decode(Some(&raw)) else { panic!("clean") };
        assert_eq!(ids(&registry), [id(1)]);
        assert!(registry.contains(&id(7)), "its ID stays taken");
        assert!(!registry.push(AccountRecord::new(id(7), Network::Matrix)));
        registry.push(record(2));
        let Decoded::Clean(again) = Registry::decode(Some(&registry.encode())) else { panic!("clean") };
        assert_eq!(again.others(), [future]);
        assert_eq!(ids(&again), [id(1), id(2)]);
    }

    #[test]
    fn a_newer_builds_registry_is_read_for_what_this_build_knows() {
        let raw = format!(
            r#"{{"version":9,"accounts":[{}],"future":true}}"#,
            serde_json::to_string(&record(1)).unwrap().replace('}', r#","future_field":1}"#)
        );
        assert_eq!(Registry::decode(Some(&raw)), Decoded::Clean(registry(&[1])));
    }

    #[test]
    fn saving_keeps_a_copy_and_loading_reads_the_secret_store_first() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        let secrets = Secrets::default();
        assert!(registry(&[1, 2]).save(&secrets, &data));
        assert_eq!(Registry::load(&secrets, &data), registry(&[1, 2]));
        assert!(dir.path().join(BACKUP_FILE).exists());
    }

    #[test]
    fn a_damaged_registry_is_rebuilt_from_the_copy_for_accounts_still_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        let secrets = Secrets::default();
        registry(&[1, 2, 3]).save(&secrets, &data);
        with_session(&secrets, 1);
        with_session(&secrets, 3);
        secrets.values.lock().unwrap().insert(REGISTRY_KEY.into(), "{garbage".into());

        let loaded = Registry::load(&secrets, &data);
        assert_eq!(ids(&loaded), [id(1), id(3)], "account 2 has no session left to sign in with");
        assert_eq!(Registry::decode(secrets.get(REGISTRY_KEY).as_deref()), Decoded::Clean(loaded), "and it's saved");
    }

    #[test]
    fn survivors_of_a_damaged_registry_keep_their_changes_over_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        let secrets = Secrets::default();
        registry(&[1, 2]).save(&secrets, &data);
        with_session(&secrets, 2);
        let mut renamed = record(1);
        renamed.name = "Work".into();
        let raw = format!(r#"{{"version":1,"accounts":[{},{{"id":7}}]}}"#, serde_json::to_string(&renamed).unwrap());
        secrets.values.lock().unwrap().insert(REGISTRY_KEY.into(), raw);

        let loaded = Registry::load(&secrets, &data);
        assert_eq!(ids(&loaded), [id(1), id(2)]);
        assert_eq!(loaded.accounts()[0].name, "Work");
    }

    #[test]
    fn a_lost_registry_comes_back_from_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        let secrets = Secrets::default();
        registry(&[1, 2]).save(&secrets, &data);
        with_session(&secrets, 1);
        with_session(&secrets, 2);
        secrets.values.lock().unwrap().remove(REGISTRY_KEY);
        assert_eq!(ids(&Registry::load(&secrets, &data)), [id(1), id(2)]);
    }

    #[test]
    fn nothing_is_written_when_there_is_nothing_to_bring_back() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        let secrets = Secrets::default();
        assert_eq!(Registry::load(&secrets, &data), Registry::default());
        assert!(secrets.get(REGISTRY_KEY).is_none());
        // A copy whose sessions can't be read (a secret store still locked) brings back nothing
        // and writes nothing over it.
        registry(&[1]).save(&Secrets::default(), &data);
        assert_eq!(Registry::load(&secrets, &data), Registry::default());
        assert!(secrets.get(REGISTRY_KEY).is_none());
        assert!(dir.path().join(BACKUP_FILE).exists());
    }

    #[test]
    fn a_pending_account_is_never_brought_back() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        let secrets = Secrets::default();
        let mut pending = registry(&[1]);
        pending.get_mut(&id(1)).unwrap().pending = true;
        pending.save(&secrets, &data);
        with_session(&secrets, 1);
        secrets.values.lock().unwrap().remove(REGISTRY_KEY);
        assert_eq!(Registry::load(&secrets, &data), Registry::default());
    }

    #[test]
    fn labels_fall_back_to_the_address() {
        let mut record = record(1);
        assert_eq!(record.label().title, "@user1:x");
        record.display_name = Some("Luke".into());
        assert_eq!(record.label().title, "Luke");
        record.name = "Work".into();
        assert_eq!(record.label().title, "Work");
    }
}
