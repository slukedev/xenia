//! The account's OMEMO state in SQLite.
//!
//! One database file per account, owned by the engine thread. It holds secret key
//! material, so `secure_delete` is on (deleted keys are overwritten, which keeps
//! forward secrecy meaningful) and writes are fully synchronous.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{OmemoError, Result};
use crate::trust::Trust;

const SCHEMA_VERSION: i64 = 1;

/// One-time prekey ids are 24-bit in libsignal's Java and C implementations.
const MAX_PREKEY_ID: u32 = 0x00FF_FFFF;

const SCHEMA: &str = "
CREATE TABLE account (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    jid TEXT NOT NULL,
    device_id INTEGER NOT NULL,
    registration_id INTEGER NOT NULL,
    identity_key_pair BLOB NOT NULL,
    next_prekey_id INTEGER NOT NULL,
    next_signed_prekey_id INTEGER NOT NULL
);
CREATE TABLE prekeys (
    id INTEGER PRIMARY KEY,
    record BLOB NOT NULL,
    used_at INTEGER,
    used_by_jid TEXT,
    used_by_device INTEGER
);
CREATE INDEX prekeys_used_by ON prekeys (used_by_jid, used_by_device);
CREATE TABLE signed_prekeys (
    id INTEGER PRIMARY KEY,
    record BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    superseded_at INTEGER
);
CREATE TABLE sessions (
    jid TEXT NOT NULL,
    device_id INTEGER NOT NULL,
    record BLOB NOT NULL,
    PRIMARY KEY (jid, device_id)
) WITHOUT ROWID;
CREATE TABLE identities (
    jid TEXT NOT NULL,
    device_id INTEGER NOT NULL,
    identity_key BLOB NOT NULL,
    trust INTEGER NOT NULL,
    first_seen INTEGER NOT NULL,
    PRIMARY KEY (jid, device_id)
) WITHOUT ROWID;
CREATE TABLE verified_accounts (
    jid TEXT PRIMARY KEY
) WITHOUT ROWID;
";

/// Where the account's OMEMO database lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreLocation {
    /// A database file, created if missing. Use one file per account.
    Path(PathBuf),
    /// A throwaway database that disappears when the engine closes (tests, previews).
    InMemory,
}

impl From<PathBuf> for StoreLocation {
    fn from(path: PathBuf) -> Self {
        Self::Path(path)
    }
}

impl From<&std::path::Path> for StoreLocation {
    fn from(path: &std::path::Path) -> Self {
        Self::Path(path.to_path_buf())
    }
}

/// The stored account row.
pub(crate) struct AccountRow {
    pub jid: String,
    pub device_id: u32,
    pub registration_id: u32,
    pub identity_key_pair: Vec<u8>,
}

/// A remote device's stored identity.
pub(crate) struct IdentityRow {
    pub device_id: u32,
    pub identity_key: Vec<u8>,
    pub trust: Trust,
}

pub(crate) struct CurrentSignedPreKey {
    pub record: Vec<u8>,
    pub created_at: i64,
}

pub(crate) struct Store {
    conn: Connection,
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
}

fn device_from_db(value: i64) -> Result<u32> {
    u32::try_from(value).map_err(|_| OmemoError::CorruptStore("device id out of range"))
}

impl Store {
    pub fn open(location: &StoreLocation) -> Result<Self> {
        let conn = match location {
            StoreLocation::Path(path) => Connection::open(path)?,
            StoreLocation::InMemory => Connection::open_in_memory()?,
        };
        conn.execute_batch(
            "PRAGMA secure_delete = ON;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = FULL;",
        )?;
        if matches!(location, StoreLocation::Path(_)) {
            // WAL keeps a crash from tearing a ratchet update in half without making
            // every write rewrite the main file.
            conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        }
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let version: i64 = self.conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        match version {
            0 => {
                self.conn.execute_batch(&format!(
                    "BEGIN IMMEDIATE; {SCHEMA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
                ))?;
                Ok(())
            }
            SCHEMA_VERSION => Ok(()),
            newer => Err(OmemoError::UnsupportedSchema(newer)),
        }
    }

    pub fn begin(&self) -> Result<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(())
    }

    pub fn commit(&self) -> Result<()> {
        self.conn.execute_batch("COMMIT")?;
        Ok(())
    }

    pub fn rollback(&self) -> Result<()> {
        self.conn.execute_batch("ROLLBACK")?;
        Ok(())
    }

    pub fn savepoint(&self) -> Result<()> {
        self.conn.execute_batch("SAVEPOINT device")?;
        Ok(())
    }

    pub fn release_savepoint(&self) -> Result<()> {
        self.conn.execute_batch("RELEASE device")?;
        Ok(())
    }

    pub fn rollback_to_savepoint(&self) -> Result<()> {
        self.conn.execute_batch("ROLLBACK TO device; RELEASE device")?;
        Ok(())
    }

    // Account

    pub fn account(&self) -> Result<Option<AccountRow>> {
        self.conn
            .query_row("SELECT jid, device_id, registration_id, identity_key_pair FROM account", [], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, Vec<u8>>(3)?))
            })
            .optional()?
            .map(|(jid, device_id, registration_id, identity_key_pair)| {
                Ok(AccountRow {
                    jid,
                    device_id: device_from_db(device_id)?,
                    registration_id: u32::try_from(registration_id)
                        .map_err(|_| OmemoError::CorruptStore("registration id"))?,
                    identity_key_pair,
                })
            })
            .transpose()
    }

    pub fn create_account(&self, account: &AccountRow) -> Result<()> {
        self.conn.execute(
            "INSERT INTO account (id, jid, device_id, registration_id, identity_key_pair,
                                  next_prekey_id, next_signed_prekey_id)
             VALUES (1, ?1, ?2, ?3, ?4, 1, 1)",
            params![account.jid, account.device_id, account.registration_id, account.identity_key_pair],
        )?;
        Ok(())
    }

    // One-time prekeys

    /// Reserves `count` fresh prekey ids. Ids are handed out in sequence and never
    /// reused while a prekey with that id exists, so a peer holding an old bundle
    /// cannot address a different key under a familiar id.
    pub fn allocate_prekey_ids(&self, count: usize) -> Result<Vec<u32>> {
        let mut next: u32 = self.conn.query_row("SELECT next_prekey_id FROM account", [], |row| row.get(0))?;
        let mut ids = Vec::with_capacity(count);
        let mut probed = 0u32;
        while ids.len() < count {
            if probed == MAX_PREKEY_ID {
                return Err(OmemoError::CorruptStore("no free prekey id"));
            }
            probed += 1;
            let candidate = next;
            next = if next >= MAX_PREKEY_ID { 1 } else { next + 1 };
            let taken: bool =
                self.conn
                    .query_row("SELECT EXISTS (SELECT 1 FROM prekeys WHERE id = ?1)", [candidate], |row| row.get(0))?;
            if !taken {
                ids.push(candidate);
            }
        }
        self.conn.execute("UPDATE account SET next_prekey_id = ?1", [next])?;
        Ok(ids)
    }

    pub fn insert_prekey(&self, id: u32, record: &[u8]) -> Result<()> {
        self.conn.execute("INSERT INTO prekeys (id, record) VALUES (?1, ?2)", params![id, record])?;
        Ok(())
    }

    pub fn prekey(&self, id: u32) -> Result<Option<Vec<u8>>> {
        Ok(self.conn.query_row("SELECT record FROM prekeys WHERE id = ?1", [id], |row| row.get(0)).optional()?)
    }

    /// Marks a prekey as consumed by a sender. It is deleted once that sender's
    /// session is confirmed, or after the grace period.
    pub fn mark_prekey_used(&self, id: u32, jid: &str, device_id: u32, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE prekeys SET used_at = COALESCE(used_at, ?2), used_by_jid = ?3,
                                used_by_device = ?4
             WHERE id = ?1",
            params![id, now, jid, device_id],
        )?;
        Ok(())
    }

    pub fn delete_prekeys_used_by(&self, jid: &str, device_id: u32) -> Result<usize> {
        Ok(self
            .conn
            .execute("DELETE FROM prekeys WHERE used_by_jid = ?1 AND used_by_device = ?2", params![jid, device_id])?)
    }

    pub fn delete_prekeys_used_before(&self, cutoff: i64) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM prekeys WHERE used_at IS NOT NULL AND used_at <= ?1", [cutoff])?)
    }

    pub fn unused_prekeys(&self) -> Result<Vec<Vec<u8>>> {
        let mut statement = self.conn.prepare("SELECT record FROM prekeys WHERE used_at IS NULL ORDER BY id")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn unused_prekey_count(&self) -> Result<usize> {
        let count: i64 =
            self.conn.query_row("SELECT COUNT(*) FROM prekeys WHERE used_at IS NULL", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    #[cfg(test)]
    pub fn prekey_count(&self) -> Result<usize> {
        let count: i64 = self.conn.query_row("SELECT COUNT(*) FROM prekeys", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    // Signed prekeys

    pub fn allocate_signed_prekey_id(&self) -> Result<u32> {
        let id: u32 = self.conn.query_row("SELECT next_signed_prekey_id FROM account", [], |row| row.get(0))?;
        let next = if id >= MAX_PREKEY_ID { 1 } else { id + 1 };
        self.conn.execute("UPDATE account SET next_signed_prekey_id = ?1", [next])?;
        Ok(id)
    }

    /// Stores a new signed prekey and makes it the current one; the previous ones
    /// stay usable for in-flight messages until the grace period ends.
    pub fn insert_current_signed_prekey(&self, id: u32, record: &[u8], now: i64) -> Result<()> {
        self.conn.execute("UPDATE signed_prekeys SET superseded_at = ?1 WHERE superseded_at IS NULL", [now])?;
        self.conn.execute(
            "INSERT OR REPLACE INTO signed_prekeys (id, record, created_at) VALUES (?1, ?2, ?3)",
            params![id, record, now],
        )?;
        Ok(())
    }

    pub fn signed_prekey(&self, id: u32) -> Result<Option<Vec<u8>>> {
        Ok(self.conn.query_row("SELECT record FROM signed_prekeys WHERE id = ?1", [id], |row| row.get(0)).optional()?)
    }

    pub fn current_signed_prekey(&self) -> Result<Option<CurrentSignedPreKey>> {
        Ok(self
            .conn
            .query_row(
                "SELECT record, created_at FROM signed_prekeys
                 WHERE superseded_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1",
                [],
                |row| Ok(CurrentSignedPreKey { record: row.get(0)?, created_at: row.get(1)? }),
            )
            .optional()?)
    }

    pub fn delete_signed_prekeys_superseded_before(&self, cutoff: i64) -> Result<usize> {
        Ok(self
            .conn
            .execute("DELETE FROM signed_prekeys WHERE superseded_at IS NOT NULL AND superseded_at <= ?1", [cutoff])?)
    }

    #[cfg(test)]
    pub fn signed_prekey_count(&self) -> Result<usize> {
        let count: i64 = self.conn.query_row("SELECT COUNT(*) FROM signed_prekeys", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    // Sessions

    pub fn session(&self, jid: &str, device_id: u32) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT record FROM sessions WHERE jid = ?1 AND device_id = ?2",
                params![jid, device_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn store_session(&self, jid: &str, device_id: u32, record: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sessions (jid, device_id, record) VALUES (?1, ?2, ?3)
             ON CONFLICT (jid, device_id) DO UPDATE SET record = excluded.record",
            params![jid, device_id, record],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, jid: &str, device_id: u32) -> Result<()> {
        self.conn.execute("DELETE FROM sessions WHERE jid = ?1 AND device_id = ?2", params![jid, device_id])?;
        Ok(())
    }

    // Remote identities

    pub fn identity(&self, jid: &str, device_id: u32) -> Result<Option<IdentityRow>> {
        self.conn
            .query_row(
                "SELECT identity_key, trust FROM identities WHERE jid = ?1 AND device_id = ?2",
                params![jid, device_id],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?
            .map(|(identity_key, trust)| Ok(IdentityRow { device_id, identity_key, trust: Trust::from_db(trust)? }))
            .transpose()
    }

    pub fn identities(&self, jid: &str) -> Result<Vec<IdentityRow>> {
        let mut statement = self.conn.prepare(
            "SELECT device_id, identity_key, trust FROM identities WHERE jid = ?1
             ORDER BY first_seen, device_id",
        )?;
        let rows = statement
            .query_map([jid], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, i64>(2)?)))?;
        rows.map(|row| {
            let (device_id, identity_key, trust) = row?;
            Ok(IdentityRow { device_id: device_from_db(device_id)?, identity_key, trust: Trust::from_db(trust)? })
        })
        .collect()
    }

    pub fn insert_identity(
        &self,
        jid: &str,
        device_id: u32,
        identity_key: &[u8],
        trust: Trust,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO identities (jid, device_id, identity_key, trust, first_seen)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![jid, device_id, identity_key, trust.to_db(), now],
        )?;
        Ok(())
    }

    pub fn set_trust(&self, jid: &str, device_id: u32, trust: Trust) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE identities SET trust = ?3 WHERE jid = ?1 AND device_id = ?2",
            params![jid, device_id, trust.to_db()],
        )?;
        Ok(changed > 0)
    }

    /// Records that the user verified a device of `jid`: from now on, new devices of
    /// that account are not trusted blindly, even if the verified one is distrusted
    /// later.
    pub fn end_blind_trust(&self, jid: &str) -> Result<()> {
        self.conn.execute("INSERT OR IGNORE INTO verified_accounts (jid) VALUES (?1)", [jid])?;
        Ok(())
    }

    pub fn blind_trust_ended(&self, jid: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT EXISTS (SELECT 1 FROM verified_accounts WHERE jid = ?1)", [jid], |row| row.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with_account() -> Store {
        let store = Store::open(&StoreLocation::InMemory).expect("opens");
        store
            .create_account(&AccountRow {
                jid: "alice@example.org".to_owned(),
                device_id: 7,
                registration_id: 1,
                identity_key_pair: vec![1, 2, 3],
            })
            .expect("creates");
        store
    }

    #[test]
    fn prekey_ids_skip_ids_still_in_use_after_wrapping() {
        let store = store_with_account();
        store.insert_prekey(1, b"kept").expect("inserts");
        store.insert_prekey(2, b"kept").expect("inserts");
        store.conn.execute("UPDATE account SET next_prekey_id = ?1", [MAX_PREKEY_ID]).expect("updates");
        let ids = store.allocate_prekey_ids(2).expect("allocates");
        assert_eq!(ids, vec![MAX_PREKEY_ID, 3]);
    }

    #[test]
    fn prekey_ids_are_not_handed_out_twice() {
        let store = store_with_account();
        let first = store.allocate_prekey_ids(3).expect("allocates");
        let second = store.allocate_prekey_ids(3).expect("allocates");
        assert_eq!(first, vec![1, 2, 3]);
        assert_eq!(second, vec![4, 5, 6]);
    }

    #[test]
    fn used_prekeys_leave_the_unused_set_but_stay_readable() {
        let store = store_with_account();
        store.insert_prekey(1, b"one").expect("inserts");
        store.insert_prekey(2, b"two").expect("inserts");
        store.mark_prekey_used(1, "bob@example.org", 9, 100).expect("marks");
        assert_eq!(store.unused_prekeys().expect("lists"), vec![b"two".to_vec()]);
        assert_eq!(store.prekey(1).expect("reads"), Some(b"one".to_vec()));
        assert_eq!(store.delete_prekeys_used_by("bob@example.org", 8).expect("deletes"), 0);
        assert_eq!(store.delete_prekeys_used_by("bob@example.org", 9).expect("deletes"), 1);
        assert_eq!(store.prekey(1).expect("reads"), None);
    }

    #[test]
    fn a_new_signed_prekey_supersedes_the_old_one_without_deleting_it() {
        let store = store_with_account();
        store.insert_current_signed_prekey(1, b"old", 10).expect("inserts");
        store.insert_current_signed_prekey(2, b"new", 20).expect("inserts");
        assert_eq!(store.current_signed_prekey().expect("reads").map(|key| key.record), Some(b"new".to_vec()));
        assert_eq!(store.signed_prekey(1).expect("reads"), Some(b"old".to_vec()));
        assert_eq!(store.delete_signed_prekeys_superseded_before(19).expect("deletes"), 0);
        assert_eq!(store.delete_signed_prekeys_superseded_before(20).expect("deletes"), 1);
        assert_eq!(store.signed_prekey(1).expect("reads"), None);
        assert_eq!(store.signed_prekey(2).expect("reads"), Some(b"new".to_vec()));
    }

    #[test]
    fn rejects_a_newer_schema() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("omemo.sqlite3");
        {
            let conn = Connection::open(&path).expect("opens");
            conn.execute_batch("PRAGMA user_version = 99").expect("sets");
        }
        assert!(matches!(Store::open(&StoreLocation::Path(path)), Err(OmemoError::UnsupportedSchema(99))));
    }
}
