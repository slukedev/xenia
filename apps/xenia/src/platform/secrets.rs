//! Where Xenia keeps secrets: the platform's own store, never a file.
//!
//! | Platform | Store |
//! |---|---|
//! | macOS | The login Keychain |
//! | iOS | The data protection Keychain, this device only, readable after first unlock |
//! | Windows | Credential Manager, long values split across several credentials |
//! | Linux and BSD | The Secret Service (GNOME Keyring, KWallet) over D-Bus |
//! | Android | Values encrypted with a key held in the Android Keystore |
//!
//! When the store can't be reached the app says so and stops: nothing falls back to a file.

use std::{collections::HashMap, sync::Arc};

use keyring_core::{CredentialStore, Entry};
use xenia_core::SecretStore;

/// The Keychain service and the name every platform files Xenia's secrets under.
pub const SERVICE: &str = "dev.xenia.session";

/// A key that is never saved, read to learn whether the store answers.
const PROBE_KEY: &str = "xenia.store-check";

/// Why the platform's secret store can't be used. Carries no secret and no platform detail
/// that could hold one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecretsError {
    /// This build has no secret store for the platform.
    #[error("no secret store on this platform")]
    Unsupported,
    /// The store exists but didn't answer: no Secret Service running, a locked or denied keychain.
    #[error("the secret store can't be reached")]
    Unavailable,
}

/// A [`SecretStore`] that can say whether it works before the core relies on it.
pub trait AppSecretStore: SecretStore {
    /// `Ok` when the store answers reads and writes can be expected to work.
    fn check(&self) -> Result<(), SecretsError>;
}

/// The platform's secret store, or why there is none.
pub fn system_store() -> Result<Arc<dyn AppSecretStore>, SecretsError> {
    let store = platform_store()?;
    let secrets = KeyringSecrets::new(store, CHUNK_BYTES);
    secrets.check()?;
    Ok(Arc::new(secrets))
}

#[cfg(target_os = "macos")]
fn platform_store() -> Result<Arc<CredentialStore>, SecretsError> {
    let store = apple_native_keyring_store::keychain::Store::new().map_err(|_| SecretsError::Unavailable)?;
    Ok(store)
}

#[cfg(target_os = "ios")]
fn platform_store() -> Result<Arc<CredentialStore>, SecretsError> {
    let store = apple_native_keyring_store::protected::Store::new().map_err(|_| SecretsError::Unavailable)?;
    Ok(store)
}

#[cfg(target_os = "windows")]
fn platform_store() -> Result<Arc<CredentialStore>, SecretsError> {
    let store = windows_native_keyring_store::Store::new().map_err(|_| SecretsError::Unavailable)?;
    Ok(store)
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
fn platform_store() -> Result<Arc<CredentialStore>, SecretsError> {
    let store = zbus_secret_service_keyring_store::Store::new().map_err(|_| SecretsError::Unavailable)?;
    Ok(store)
}

#[cfg(target_os = "android")]
fn platform_store() -> Result<Arc<CredentialStore>, SecretsError> {
    let store = android_native_keyring_store::Store::new().map_err(|_| SecretsError::Unavailable)?;
    Ok(store)
}

#[cfg(not(any(unix, windows)))]
fn platform_store() -> Result<Arc<CredentialStore>, SecretsError> {
    Err(SecretsError::Unsupported)
}

/// Credential Manager holds at most 2560 bytes per credential; longer values (the account list
/// with many accounts) are split. Other stores take any length.
#[cfg(target_os = "windows")]
const CHUNK_BYTES: Option<usize> = Some(2048);
#[cfg(not(target_os = "windows"))]
const CHUNK_BYTES: Option<usize> = None;

/// Secrets in a keyring-core store, as UTF-8 bytes under [`SERVICE`].
pub struct KeyringSecrets {
    store: Arc<CredentialStore>,
    /// Values longer than this are split across several entries.
    chunk: Option<usize>,
}

impl KeyringSecrets {
    pub fn new(store: Arc<CredentialStore>, chunk: Option<usize>) -> Self {
        Self { store, chunk }
    }

    fn entry(&self, key: &str) -> Option<Entry> {
        Entry::new_in_store(&self.store, SERVICE, key).ok()
    }

    fn read(&self, key: &str) -> Read {
        let Some(entry) = self.entry(key) else { return Read::Failed };
        match entry.get_secret() {
            Ok(bytes) => String::from_utf8(bytes).map_or(Read::Failed, Read::Found),
            Err(keyring_core::Error::NoEntry) => Read::Missing,
            Err(_) => Read::Failed,
        }
    }

    fn write(&self, key: &str, value: &str) -> bool {
        self.entry(key).is_some_and(|entry| entry.set_secret(value.as_bytes()).is_ok())
    }

    fn remove(&self, key: &str) {
        if let Some(entry) = self.entry(key) {
            let _ = entry.delete_credential();
        }
    }
}

enum Read {
    Found(String),
    Missing,
    Failed,
}

/// The first character says how a value is kept when values may be split: whole, or as a count
/// of parts kept under `key#0`, `key#1`, ...
const WHOLE: char = 'v';
const PARTS: char = 'p';

fn part_key(key: &str, index: usize) -> String {
    format!("{key}#{index}")
}

impl SecretStore for KeyringSecrets {
    fn load(&self, key: String) -> Option<String> {
        let Read::Found(stored) = self.read(&key) else { return None };
        if self.chunk.is_none() {
            return Some(stored);
        }
        let mut chars = stored.chars();
        match chars.next() {
            Some(WHOLE) => Some(chars.as_str().to_owned()),
            Some(PARTS) => {
                let count: usize = chars.as_str().parse().ok()?;
                let mut value = String::new();
                for index in 0..count {
                    let Read::Found(part) = self.read(&part_key(&key, index)) else {
                        log::warn!("A saved secret is missing a part; it reads as absent");
                        return None;
                    };
                    value.push_str(&part);
                }
                Some(value)
            }
            _ => None,
        }
    }

    fn save(&self, key: String, value: String) -> bool {
        let Some(limit) = self.chunk else { return self.write(&key, &value) };
        let before = self.parts_of(&key);
        let saved = if value.len() < limit {
            self.write(&key, &format!("{WHOLE}{value}"))
        } else {
            let parts = split_utf8(&value, limit);
            // The parts first, then what points at them: stopped halfway, the old value still reads.
            parts.iter().enumerate().all(|(index, part)| self.write(&part_key(&key, index), part))
                && self.write(&key, &format!("{PARTS}{}", parts.len()))
        };
        if saved {
            let now = self.parts_of(&key);
            for index in now..before {
                self.remove(&part_key(&key, index));
            }
        }
        saved
    }

    fn delete(&self, key: String) {
        let parts = if self.chunk.is_some() { self.parts_of(&key) } else { 0 };
        self.remove(&key);
        for index in 0..parts {
            self.remove(&part_key(&key, index));
        }
    }
}

impl KeyringSecrets {
    /// How many parts the value under `key` is kept in; 0 when whole or absent.
    fn parts_of(&self, key: &str) -> usize {
        match self.read(key) {
            Read::Found(stored) => stored.strip_prefix(PARTS).and_then(|n| n.parse().ok()).unwrap_or(0),
            Read::Missing | Read::Failed => 0,
        }
    }
}

impl AppSecretStore for KeyringSecrets {
    fn check(&self) -> Result<(), SecretsError> {
        match self.read(PROBE_KEY) {
            Read::Found(_) | Read::Missing => Ok(()),
            Read::Failed => Err(SecretsError::Unavailable),
        }
    }
}

/// `value` in pieces of at most `limit` bytes, never splitting a character.
fn split_utf8(value: &str, limit: usize) -> Vec<&str> {
    let limit = limit.max(4);
    let mut parts = Vec::new();
    let mut rest = value;
    while !rest.is_empty() {
        let mut end = limit.min(rest.len());
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (part, tail) = rest.split_at(end);
        parts.push(part);
        rest = tail;
    }
    parts
}

/// Secrets held in memory for the process's life: tests and previews only. Nothing reaches disk.
#[derive(Default)]
pub struct MemorySecrets {
    values: std::sync::Mutex<HashMap<String, String>>,
}

impl MemorySecrets {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MemorySecrets {
    fn load(&self, key: String) -> Option<String> {
        self.values.lock().ok()?.get(&key).cloned()
    }

    fn save(&self, key: String, value: String) -> bool {
        self.values.lock().map(|mut values| values.insert(key, value)).is_ok()
    }

    fn delete(&self, key: String) {
        if let Ok(mut values) = self.values.lock() {
            values.remove(&key);
        }
    }
}

impl AppSecretStore for MemorySecrets {
    fn check(&self) -> Result<(), SecretsError> {
        Ok(())
    }
}

/// A store that never answers, as a locked or missing keychain: tests of the failure path.
pub struct UnavailableSecrets;

impl SecretStore for UnavailableSecrets {
    fn load(&self, _key: String) -> Option<String> {
        None
    }

    fn save(&self, _key: String, _value: String) -> bool {
        false
    }

    fn delete(&self, _key: String) {}
}

impl AppSecretStore for UnavailableSecrets {
    fn check(&self) -> Result<(), SecretsError> {
        Err(SecretsError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// keyring-core's in-memory sample store isn't built without its `sample` feature; this
    /// stands in for a platform store with a size limit like Credential Manager's.
    fn chunked(limit: usize) -> (KeyringSecrets, Arc<CredentialStore>) {
        let store: Arc<CredentialStore> = test_store::Store::new(limit);
        (KeyringSecrets::new(Arc::clone(&store), Some(limit)), store)
    }

    #[test]
    fn splits_on_character_boundaries() {
        let value = "aé€😀".repeat(10);
        for limit in [4, 5, 7, 16] {
            let parts = split_utf8(&value, limit);
            assert!(parts.iter().all(|p| p.len() <= limit.max(4)));
            assert_eq!(parts.concat(), value);
        }
        assert!(split_utf8("", 8).is_empty());
    }

    #[test]
    fn long_values_round_trip_in_parts_and_shrink_cleanly() {
        let (secrets, store) = chunked(16);
        let long = "x".repeat(100);
        assert!(secrets.save("k".into(), long.clone()));
        assert_eq!(secrets.load("k".into()), Some(long));
        assert!(test_store::count(&store) > 2);

        assert!(secrets.save("k".into(), "short".into()));
        assert_eq!(secrets.load("k".into()), Some("short".into()));
        assert_eq!(test_store::count(&store), 1, "old parts go");

        secrets.delete("k".into());
        assert_eq!(secrets.load("k".into()), None);
        assert_eq!(test_store::count(&store), 0);
    }

    #[test]
    fn a_value_that_looks_like_a_header_stays_itself() {
        let (secrets, _) = chunked(64);
        assert!(secrets.save("k".into(), "p3".into()));
        assert_eq!(secrets.load("k".into()), Some("p3".into()));
    }

    #[test]
    fn a_store_that_fails_reads_reports_unavailable() {
        let store: Arc<CredentialStore> = test_store::Store::failing();
        assert_eq!(KeyringSecrets::new(store, None).check(), Err(SecretsError::Unavailable));
        assert!(MemorySecrets::new().check().is_ok());
    }

    mod test_store {
        use std::{
            any::Any,
            collections::HashMap,
            sync::{Arc, Mutex},
        };

        use keyring_core::{
            Entry, Error, Result,
            api::{Credential, CredentialApi, CredentialStoreApi},
        };

        pub struct Store {
            values: Arc<Mutex<HashMap<String, Vec<u8>>>>,
            limit: usize,
            fails: bool,
        }

        impl Store {
            pub fn new(limit: usize) -> Arc<Self> {
                Arc::new(Self { values: Arc::default(), limit, fails: false })
            }

            pub fn failing() -> Arc<Self> {
                Arc::new(Self { values: Arc::default(), limit: usize::MAX, fails: true })
            }
        }

        pub fn count(store: &Arc<keyring_core::CredentialStore>) -> usize {
            let store = store.as_any().downcast_ref::<Store>().map(|s| s.values.clone());
            store.map_or(0, |values| values.lock().map_or(0, |v| v.len()))
        }

        impl std::fmt::Debug for Store {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("TestStore")
            }
        }

        impl CredentialStoreApi for Store {
            fn vendor(&self) -> String {
                "test".into()
            }

            fn id(&self) -> String {
                "test".into()
            }

            fn build(&self, service: &str, user: &str, _modifiers: Option<&HashMap<&str, &str>>) -> Result<Entry> {
                let cred = Cred {
                    key: format!("{service}/{user}"),
                    values: self.values.clone(),
                    limit: self.limit,
                    fails: self.fails,
                };
                Ok(Entry::new_with_credential(Arc::new(cred)))
            }

            fn as_any(&self) -> &dyn Any {
                self
            }
        }

        #[derive(Debug)]
        struct Cred {
            key: String,
            values: Arc<Mutex<HashMap<String, Vec<u8>>>>,
            limit: usize,
            fails: bool,
        }

        impl CredentialApi for Cred {
            fn set_secret(&self, secret: &[u8]) -> Result<()> {
                if self.fails {
                    return Err(Error::NoStorageAccess("locked".into()));
                }
                if secret.len() > self.limit {
                    return Err(Error::TooLong("secret".into(), self.limit as u32));
                }
                self.values.lock().map_err(|_| Error::NoEntry)?.insert(self.key.clone(), secret.to_vec());
                Ok(())
            }

            fn get_secret(&self) -> Result<Vec<u8>> {
                if self.fails {
                    return Err(Error::NoStorageAccess("locked".into()));
                }
                self.values.lock().map_err(|_| Error::NoEntry)?.get(&self.key).cloned().ok_or(Error::NoEntry)
            }

            fn delete_credential(&self) -> Result<()> {
                self.values.lock().map_err(|_| Error::NoEntry)?.remove(&self.key).map(|_| ()).ok_or(Error::NoEntry)
            }

            fn get_credential(&self) -> Result<Option<Arc<Credential>>> {
                Ok(None)
            }

            fn get_specifiers(&self) -> Option<(String, String)> {
                None
            }

            fn as_any(&self) -> &dyn Any {
                self
            }

            fn debug_fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                std::fmt::Debug::fmt(self, f)
            }
        }
    }
}
