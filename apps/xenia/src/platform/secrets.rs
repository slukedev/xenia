//! Where Xenia keeps secrets: the platform's own store, never a file.
//!
//! | Platform | Store |
//! |---|---|
//! | macOS | The login Keychain |
//! | iOS | The data protection Keychain, this device only, readable after first unlock (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`), so a push can be read while the phone is locked but nothing moves to another device |
//! | Windows | Credential Manager with Local persistence (this computer only, never roamed to a domain), long values split across several credentials |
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

/// How each entry is kept, as the platform's keyring store names it.
#[cfg(target_os = "ios")]
const MODIFIERS: &[(&str, &str)] = &[("access-policy", "AfterFirstUnlockThisDeviceOnly")];
#[cfg(target_os = "windows")]
const MODIFIERS: &[(&str, &str)] = &[("persistence", "Local")];
#[cfg(not(any(target_os = "ios", target_os = "windows")))]
const MODIFIERS: &[(&str, &str)] = &[];

/// Credential Manager holds at most 2560 bytes per credential; longer values (the account list
/// with many accounts) are split. Other stores take any length.
#[cfg(target_os = "windows")]
const CHUNK_BYTES: Option<usize> = Some(2048);
#[cfg(not(target_os = "windows"))]
const CHUNK_BYTES: Option<usize> = None;

/// Secrets in a keyring-core store, as UTF-8 bytes under [`SERVICE`].
pub struct KeyringSecrets {
    store: Arc<CredentialStore>,
    modifiers: HashMap<&'static str, &'static str>,
    /// Values longer than this are split across several entries.
    chunk: Option<usize>,
}

impl KeyringSecrets {
    pub fn new(store: Arc<CredentialStore>, chunk: Option<usize>) -> Self {
        Self { store, modifiers: MODIFIERS.iter().copied().collect(), chunk }
    }

    fn entry(&self, key: &str) -> Option<Entry> {
        Entry::new_in_store_with_modifiers(&self.store, SERVICE, key, &self.modifiers).ok()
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

/// The first character says how a value is kept when values may be split: whole, or as parts.
/// A split value's header is `p{generation}.{count}`, its parts under `key#{generation}.0`, ...;
/// an older header `p{count}` has its parts under `key#0`, ...
const WHOLE: char = 'v';
const PARTS: char = 'p';

/// Where a split value's parts are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Parts {
    generation: Option<u64>,
    count: usize,
}

impl Parts {
    fn parse(header: &str) -> Option<Self> {
        let rest = header.strip_prefix(PARTS)?;
        match rest.split_once('.') {
            Some((generation, count)) => {
                Some(Self { generation: Some(generation.parse().ok()?), count: count.parse().ok()? })
            }
            None => Some(Self { generation: None, count: rest.parse().ok()? }),
        }
    }

    fn header(&self) -> String {
        match self.generation {
            Some(generation) => format!("{PARTS}{generation}.{}", self.count),
            None => format!("{PARTS}{}", self.count),
        }
    }

    fn key(&self, key: &str, index: usize) -> String {
        match self.generation {
            Some(generation) => format!("{key}#{generation}.{index}"),
            None => format!("{key}#{index}"),
        }
    }
}

impl SecretStore for KeyringSecrets {
    fn load(&self, key: String) -> Option<String> {
        let stored = match self.read(&key) {
            Read::Found(stored) => stored,
            Read::Missing => return None,
            Read::Failed => {
                // The trait has no way to say "couldn't read": it reads as absent, noted here.
                log::warn!("The secret store didn't answer a read; the value reads as absent");
                return None;
            }
        };
        if self.chunk.is_none() {
            return Some(stored);
        }
        if let Some(value) = stored.strip_prefix(WHOLE) {
            return Some(value.to_owned());
        }
        let parts = Parts::parse(&stored)?;
        let mut value = String::new();
        for index in 0..parts.count {
            match self.read(&parts.key(&key, index)) {
                Read::Found(part) => value.push_str(&part),
                Read::Missing => {
                    log::warn!("A saved secret is missing a part; it reads as absent");
                    return None;
                }
                Read::Failed => {
                    log::warn!("The secret store didn't answer a read; the value reads as absent");
                    return None;
                }
            }
        }
        Some(value)
    }

    fn save(&self, key: String, value: String) -> bool {
        let Some(limit) = self.chunk else { return self.write(&key, &value) };
        let before = self.parts_of(&key);
        let (saved, written) = if value.len() < limit {
            (self.write(&key, &format!("{WHOLE}{value}")), None)
        } else {
            // A fresh generation of parts, then the header that points at them, then the old
            // parts go: stopped anywhere, the header names a whole value, old or new.
            let pieces = split_utf8(&value, limit);
            let generation = before.and_then(|b| b.generation).map_or(1, |g| g.wrapping_add(1));
            let parts = Parts { generation: Some(generation), count: pieces.len() };
            let saved = pieces.iter().enumerate().all(|(index, piece)| self.write(&parts.key(&key, index), piece))
                && self.write(&key, &parts.header());
            (saved, Some(parts))
        };
        let stale = if saved { before } else { written };
        if let Some(stale) = stale {
            for index in 0..stale.count {
                self.remove(&stale.key(&key, index));
            }
        }
        saved
    }

    fn delete(&self, key: String) {
        let parts = if self.chunk.is_some() { self.parts_of(&key) } else { None };
        self.remove(&key);
        if let Some(parts) = parts {
            for index in 0..parts.count {
                self.remove(&parts.key(&key, index));
            }
        }
    }
}

impl KeyringSecrets {
    /// Where the value under `key` keeps its parts; `None` when whole or absent.
    fn parts_of(&self, key: &str) -> Option<Parts> {
        match self.read(key) {
            Read::Found(stored) => Parts::parse(&stored),
            Read::Missing | Read::Failed => None,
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
    fn a_new_long_value_never_overwrites_the_parts_the_header_names() {
        let (secrets, store) = chunked(16);
        let first = "a".repeat(40);
        let second = "b".repeat(40);
        assert!(secrets.save("k".into(), first));
        assert!(secrets.save("k".into(), second.clone()));
        assert_eq!(secrets.load("k".into()), Some(second));
        // The header and the second generation's three parts; the first generation is gone.
        assert_eq!(test_store::count(&store), 4);
    }

    #[test]
    fn a_save_stopped_halfway_leaves_the_old_value() {
        let (secrets, store) = chunked(16);
        let old = "a".repeat(40);
        assert!(secrets.save("k".into(), old.clone()));
        test_store::fail_writes_after(&store, 1);
        assert!(!secrets.save("k".into(), "b".repeat(40)));
        test_store::fail_writes_after(&store, usize::MAX);
        assert_eq!(secrets.load("k".into()), Some(old), "the old header still names whole parts");
        assert_eq!(test_store::count(&store), 4, "the new generation's parts are cleared");
    }

    #[test]
    fn values_split_by_older_builds_still_read() {
        let (secrets, store) = chunked(16);
        let entry = |key: &str| Entry::new_in_store(&store, SERVICE, key).expect("an entry");
        entry("k#0").set_secret(b"hello ").expect("a part");
        entry("k#1").set_secret(b"world").expect("a part");
        entry("k").set_secret(b"p2").expect("a header");
        assert_eq!(secrets.load("k".into()), Some("hello world".into()));
        assert!(secrets.save("k".into(), "x".repeat(40)));
        assert_eq!(secrets.load("k".into()), Some("x".repeat(40)));
        assert_eq!(test_store::count(&store), 4, "the older parts go");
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
            /// Writes left before they fail.
            writes: Arc<Mutex<usize>>,
        }

        impl Store {
            pub fn new(limit: usize) -> Arc<Self> {
                Arc::new(Self { values: Arc::default(), limit, fails: false, writes: Arc::new(Mutex::new(usize::MAX)) })
            }

            pub fn failing() -> Arc<Self> {
                Arc::new(Self {
                    values: Arc::default(),
                    limit: usize::MAX,
                    fails: true,
                    writes: Arc::new(Mutex::new(usize::MAX)),
                })
            }
        }

        pub fn count(store: &Arc<keyring_core::CredentialStore>) -> usize {
            let store = store.as_any().downcast_ref::<Store>().map(|s| s.values.clone());
            store.map_or(0, |values| values.lock().map_or(0, |v| v.len()))
        }

        pub fn fail_writes_after(store: &Arc<keyring_core::CredentialStore>, writes: usize) {
            if let Some(store) = store.as_any().downcast_ref::<Store>()
                && let Ok(mut left) = store.writes.lock()
            {
                *left = writes;
            }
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
                    writes: self.writes.clone(),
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
            writes: Arc<Mutex<usize>>,
        }

        impl CredentialApi for Cred {
            fn set_secret(&self, secret: &[u8]) -> Result<()> {
                if self.fails {
                    return Err(Error::NoStorageAccess("locked".into()));
                }
                {
                    let mut left = self.writes.lock().map_err(|_| Error::NoEntry)?;
                    if *left == 0 {
                        return Err(Error::NoStorageAccess("full".into()));
                    }
                    if *left != usize::MAX {
                        *left -= 1;
                    }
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
