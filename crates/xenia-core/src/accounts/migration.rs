//! The one session from before Xenia had accounts becomes its first account.
//!
//! Before accounts, the session's secret lived under `xenia.session.v1` and its decrypted files
//! in `<cache>/files`. Now each account has its own key (`xenia.session.v1.<id>`), a place in the
//! registry and its own files folder. The account's ID is the session's store folder (already a
//! random UUID), so every process works out the same ID for it without asking anyone.
//!
//! Each step can be cut short by the app being killed, so each is written to run again: new
//! things are written before old ones are removed, a step that's done is skipped, and both
//! copies being there at once is fine (the account reads its own key first, then the old one;
//! see `MatrixAccount::load_session`). The old key goes last, once the new key reads back the
//! same session and the registry with the account is saved.

use std::path::Path;

use sha2::Digest;
use tracing::{info, warn};

use super::{AccountRecord, Registry};
use crate::{
    ids::{AccountId, Network},
    platform::SecretStore,
    session::{LEGACY_SESSION_KEY, StoredSession, session_key},
};

/// The account a session from before accounts becomes: its store folder, which Xenia always
/// named with a UUID; a folder named otherwise gets a UUID made from its name, the same every
/// time.
pub(crate) fn legacy_account_id(stored: &StoredSession) -> Option<AccountId> {
    AccountId::parse(&stored.folder).or_else(|| {
        if stored.folder.trim().is_empty() {
            return None;
        }
        let digest = sha2::Sha256::digest(stored.folder.as_bytes());
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        // A version 8 ("custom") UUID: never mistaken for a random one.
        AccountId::parse(&uuid::Builder::from_custom_bytes(bytes).into_uuid().to_string())
    })
}

fn legacy_session(secrets: &dyn SecretStore) -> Option<(String, StoredSession)> {
    let raw = secrets.load(LEGACY_SESSION_KEY.to_owned())?;
    match serde_json::from_str(&raw) {
        Ok(stored) => Some((raw, stored)),
        Err(error) => {
            // Left exactly as it is: a build that can read it may come back.
            warn!("The session from before accounts couldn't be read: {error}");
            None
        }
    }
}

/// The registry record a session from before accounts becomes.
fn record_for(stored: &StoredSession, id: AccountId) -> AccountRecord {
    let mut record = AccountRecord::new(id, Network::Matrix);
    record.address = Some(stored.session.meta.user_id.to_string());
    record.server = Some(stored.homeserver_url.trim_end_matches('/').to_owned());
    record
}

/// The account the session from before accounts will become, for the extensions, which read
/// before the app has migrated.
pub(crate) fn legacy_record(secrets: &dyn SecretStore) -> Option<AccountRecord> {
    let (_, stored) = legacy_session(secrets)?;
    let id = legacy_account_id(&stored)?;
    Some(record_for(&stored, id))
}

/// Makes the session from before accounts (if there is one) the first account. Returns its ID
/// once it's in the registry. Blocking (it moves files).
pub(crate) fn migrate(
    registry: &mut Registry,
    secrets: &dyn SecretStore,
    data_dir: &str,
    cache_dir: &str,
) -> Option<AccountId> {
    let (raw, stored) = legacy_session(secrets)?;
    let id = legacy_account_id(&stored)?;
    let key = session_key(&id);

    // 1. Its own key. One already there is newer (refreshed tokens are saved there), so it stays.
    if secrets.load(key.clone()).is_none() && !secrets.save(key.clone(), raw) {
        // The old key still opens it; the next launch tries again.
        warn!("Couldn't move the session to its account's key yet");
    }

    // 2. A place in the registry, first, as the account that was there first.
    if !registry.contains(&id) {
        registry.insert(0, record_for(&stored, id.clone()));
        if !registry.save(secrets, data_dir) {
            return Some(id);
        }
        info!("The signed-in session is now an account");
    }

    // 3. Its decrypted files, into its own folder.
    move_saved_files(cache_dir, &id);

    // 4. The old key, only once everything above can be read back.
    let moved = secrets
        .load(key)
        .and_then(|raw| serde_json::from_str::<StoredSession>(&raw).ok())
        .is_some_and(|saved| saved.folder == stored.folder);
    let registered = Registry::read(secrets).contains(&id);
    if moved && registered {
        secrets.delete(LEGACY_SESSION_KEY.to_owned());
    }
    Some(id)
}

/// Files saved for Quick Look and sharing sat in `<cache>/files/<hash>`; each account's now sit
/// in `<cache>/files/<account>/<hash>`. Folders named by a hash (32 hex digits) are the old
/// ones; account folders are UUIDs, so they're never mistaken for them.
fn move_saved_files(cache_dir: &str, id: &AccountId) {
    let root = crate::media::saved_files_root(cache_dir);
    let Ok(entries) = std::fs::read_dir(&root) else { return };
    let target = crate::media::saved_files_dir(cache_dir, id);
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_hash_folder(&name) {
            continue;
        }
        let to = target.join(&name);
        let moved = std::fs::create_dir_all(&target).and_then(|()| {
            if Path::new(&to).exists() {
                // Moved before, the old copy left behind: the moved one stays.
                std::fs::remove_dir_all(entry.path())
            } else {
                std::fs::rename(entry.path(), &to)
            }
        });
        if let Err(error) = moved {
            warn!("Couldn't move a saved file into its account's folder: {error}");
        }
    }
}

fn is_hash_folder(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::accounts::{registry::REGISTRY_KEY, saved_accounts, saved_session, tests::Secrets};

    const FOLDER: &str = "3f2b8c1e-7a4d-4e5f-9a6b-1c2d3e4f5a6b";

    fn legacy(folder: &str, token: &str) -> String {
        serde_json::json!({
            "session": { "user_id": "@luke:example.org", "device_id": "DEVICE", "access_token": token },
            "homeserver_url": "https://matrix.example.org/",
            "folder": folder,
            "passphrase": "secret",
        })
        .to_string()
    }

    struct Device {
        dir: tempfile::TempDir,
        secrets: Arc<Secrets>,
    }

    impl Device {
        /// A device as the last build before accounts left it: signed in, with a saved file.
        fn before_accounts() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let secrets = Secrets::with(&[(LEGACY_SESSION_KEY, &legacy(FOLDER, "token"))]);
            let saved = dir.path().join("cache/files/0123456789abcdef0123456789abcdef");
            std::fs::create_dir_all(&saved).unwrap();
            std::fs::write(saved.join("photo.jpg"), b"jpeg").unwrap();
            Self { dir, secrets }
        }

        fn data(&self) -> String {
            self.dir.path().join("data").to_string_lossy().into_owned()
        }

        fn cache(&self) -> String {
            self.dir.path().join("cache").to_string_lossy().into_owned()
        }

        /// A launch: the registry loaded (and repaired) as the app does, then migrated.
        fn launch(&self) -> (Registry, Option<AccountId>) {
            let mut registry = Registry::load(self.secrets.as_ref(), &self.data());
            let migrated = migrate(&mut registry, self.secrets.as_ref(), &self.data(), &self.cache());
            (registry, migrated)
        }

        fn account(&self) -> AccountId {
            AccountId::parse(FOLDER).unwrap()
        }

        fn moved_file(&self) -> std::path::PathBuf {
            self.dir.path().join("cache/files").join(FOLDER).join("0123456789abcdef0123456789abcdef/photo.jpg")
        }

        /// Everything a finished migration leaves: one account, its session under its own key
        /// and only there, its file in its folder.
        fn assert_migrated(&self) {
            let registry = Registry::read(self.secrets.as_ref());
            assert_eq!(registry.accounts().len(), 1);
            let record = &registry.accounts()[0];
            assert_eq!(record.id, self.account());
            assert_eq!(record.network, Network::Matrix);
            assert_eq!(record.address.as_deref(), Some("@luke:example.org"));
            assert_eq!(record.server.as_deref(), Some("https://matrix.example.org"));
            assert!(!record.pending);
            assert_eq!(self.secrets.keys(), [REGISTRY_KEY.to_owned(), session_key(&self.account())]);
            let session = saved_session(self.secrets.as_ref(), &self.account()).expect("the session");
            assert_eq!(session.session.tokens.access_token, "token", "the same session: no new sign-in");
            assert_eq!(session.folder, FOLDER, "the same stores");
            assert_eq!(std::fs::read(self.moved_file()).unwrap(), b"jpeg");
        }
    }

    #[test]
    fn the_signed_in_session_becomes_the_first_account() {
        let device = Device::before_accounts();
        let (registry, migrated) = device.launch();
        assert_eq!(migrated, Some(device.account()));
        assert_eq!(registry.accounts()[0].id, device.account());
        device.assert_migrated();
    }

    #[test]
    fn migrating_again_changes_nothing() {
        let device = Device::before_accounts();
        device.launch();
        let before = device.secrets.values.lock().unwrap().clone();
        let (_, migrated) = device.launch();
        assert_eq!(migrated, None, "nothing left to migrate");
        assert_eq!(*device.secrets.values.lock().unwrap(), before);
        device.assert_migrated();
    }

    #[test]
    fn a_launch_cut_short_after_any_write_finishes_on_the_next() {
        // Every point a launch can stop at: after no writes, after the first, and so on.
        for writes in 0..8 {
            let device = Device::before_accounts();
            device.secrets.crash_after(writes);
            device.launch();
            // Whatever was left, the session still opens, as the same session.
            let id = device.account();
            let session = saved_session(device.secrets.as_ref(), &id).expect("still signed in");
            assert_eq!(session.folder, FOLDER, "after {writes} writes");
            assert!(saved_accounts(Arc::clone(&device.secrets) as Arc<dyn SecretStore>).iter().any(|a| a.id == id));

            device.secrets.recover();
            device.launch();
            device.assert_migrated();
        }
    }

    #[test]
    fn a_session_under_both_keys_keeps_the_newer_one() {
        let device = Device::before_accounts();
        let key = session_key(&device.account());
        device.secrets.values.lock().unwrap().insert(key.clone(), legacy(FOLDER, "refreshed"));
        device.launch();
        let session = saved_session(device.secrets.as_ref(), &device.account()).unwrap();
        assert_eq!(session.session.tokens.access_token, "refreshed");
        assert!(device.secrets.get(LEGACY_SESSION_KEY).is_none());
    }

    #[test]
    fn the_old_key_stays_while_the_new_one_cant_be_written() {
        let device = Device::before_accounts();
        // The secret store takes nothing at all this launch.
        device.secrets.crash_after(0);
        let (registry, migrated) = device.launch();
        assert_eq!(migrated, Some(device.account()));
        assert_eq!(registry.accounts().len(), 1, "the app runs with the account all the same");
        assert!(device.secrets.get(LEGACY_SESSION_KEY).is_some());
    }

    #[test]
    fn accounts_added_since_stay_after_the_migrated_one() {
        let device = Device::before_accounts();
        let mut registry = Registry::default();
        let other = AccountRecord::new(AccountId::new_random(), Network::Matrix);
        registry.push(other.clone());
        registry.save(device.secrets.as_ref(), &device.data());
        let (registry, _) = device.launch();
        assert_eq!(registry.accounts().iter().map(|a| a.id.clone()).collect::<Vec<_>>(), [device.account(), other.id]);
    }

    #[test]
    fn an_unreadable_old_session_is_left_alone() {
        let device = Device::before_accounts();
        device.secrets.values.lock().unwrap().insert(LEGACY_SESSION_KEY.into(), "{\"from\":\"the future\"}".into());
        let (registry, migrated) = device.launch();
        assert_eq!(migrated, None);
        assert!(registry.accounts().is_empty());
        assert_eq!(device.secrets.get(LEGACY_SESSION_KEY).as_deref(), Some("{\"from\":\"the future\"}"));
    }

    #[test]
    fn a_folder_that_isnt_a_uuid_gets_the_same_id_every_time() {
        let stored: StoredSession = serde_json::from_str(&legacy("kept", "t")).unwrap();
        let id = legacy_account_id(&stored).unwrap();
        assert_eq!(legacy_account_id(&stored), Some(id.clone()));
        assert_ne!(id.as_str(), "kept");
        let empty: StoredSession = serde_json::from_str(&legacy(" ", "t")).unwrap();
        assert_eq!(legacy_account_id(&empty), None);
    }

    #[test]
    fn extensions_see_the_account_before_the_app_migrates() {
        let device = Device::before_accounts();
        let accounts = saved_accounts(Arc::clone(&device.secrets) as Arc<dyn SecretStore>);
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].id, device.account());
        assert_eq!(accounts[0].title, "@luke:example.org");
        assert!(saved_session(device.secrets.as_ref(), &device.account()).is_some());
        // Reading wrote nothing.
        assert_eq!(device.secrets.keys(), [LEGACY_SESSION_KEY.to_owned()]);
    }

    #[test]
    fn only_old_file_folders_move() {
        let device = Device::before_accounts();
        let other = device.dir.path().join("cache/files").join(AccountId::new_random().as_str());
        std::fs::create_dir_all(&other).unwrap();
        device.launch();
        assert!(other.exists(), "another account's folder stays where it is");
        assert!(!device.dir.path().join("cache/files/0123456789abcdef0123456789abcdef").exists());
    }
}
