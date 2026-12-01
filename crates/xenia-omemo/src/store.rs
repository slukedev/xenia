//! The account's OMEMO state in SQLite.
//!
//! One database file per account, owned by the engine thread. It holds secret key
//! material, so `secure_delete` is on (deleted keys are overwritten, which keeps
//! forward secrecy meaningful) and writes are fully synchronous.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};

use crate::Version;
use crate::error::{OmemoError, Result};
use crate::trust::Trust;

const SCHEMA_VERSION: i64 = 4;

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

/// OMEMO 2: its own prekeys and signed prekeys (`version` 2; 0 is OMEMO 0.3) and sessions,
/// the Ed25519 form of identity keys seen through it, and the ephemeral key of the exchange
/// that used a prekey, so a replayed exchange is recognised.
const MIGRATION_2: &str = "
ALTER TABLE prekeys ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE prekeys ADD COLUMN used_ek BLOB;
ALTER TABLE signed_prekeys ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE identities ADD COLUMN ed25519_key BLOB;
CREATE TABLE sessions_v2 (
    jid TEXT NOT NULL,
    device_id INTEGER NOT NULL,
    record BLOB NOT NULL,
    PRIMARY KEY (jid, device_id)
) WITHOUT ROWID;
";

/// The devices known to speak OMEMO 2: listed in their account's OMEMO 2 device list
/// (`spoke` 0), or seen sending OMEMO 2 (`spoke` 1). Such a device never gets OMEMO 0.3 from
/// us again, and once it spoke OMEMO 2 its OMEMO 0.3 messages are refused: either would let a
/// server that edits device lists take OMEMO 2's protections away.
const MIGRATION_3: &str = "
CREATE TABLE omemo2_devices (
    jid TEXT NOT NULL,
    device_id INTEGER NOT NULL,
    spoke INTEGER NOT NULL,
    since INTEGER NOT NULL,
    PRIMARY KEY (jid, device_id)
) WITHOUT ROWID;
";

/// When this device was created. Older stores learn it from their first signed prekey while
/// it's still there (ids start at 1), else it stays unknown.
const MIGRATION_4: &str = "
ALTER TABLE account ADD COLUMN created_at INTEGER;
UPDATE account SET created_at = (SELECT created_at FROM signed_prekeys WHERE id = 1);
";

/// How many devices of one account are remembered to speak OMEMO 2. Old devices that only
/// were listed are forgotten first.
const MAX_OMEMO2_DEVICES_PER_ACCOUNT: i64 = 256;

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
    /// The Curve25519 key as libsignal serializes it (0x05 and 32 bytes), whichever version
    /// it was learned through.
    pub identity_key: Vec<u8>,
    /// The Ed25519 form, once the device used OMEMO 2.
    pub ed25519_key: Option<Vec<u8>>,
    pub trust: Trust,
}

/// Who used a one-time prekey, and with which ephemeral key (OMEMO 2 only).
pub(crate) struct PreKeyUse {
    pub jid: String,
    pub device_id: u32,
    pub ephemeral_key: Option<Vec<u8>>,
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
            0 => self.upgrade(&[SCHEMA, MIGRATION_2, MIGRATION_3, MIGRATION_4]),
            1 => self.upgrade(&[MIGRATION_2, MIGRATION_3, MIGRATION_4]),
            2 => self.upgrade(&[MIGRATION_3, MIGRATION_4]),
            3 => self.upgrade(&[MIGRATION_4]),
            SCHEMA_VERSION => Ok(()),
            newer => Err(OmemoError::UnsupportedSchema(newer)),
        }
    }

    fn upgrade(&self, migrations: &[&str]) -> Result<()> {
        let migrations = migrations.concat();
        self.conn
            .execute_batch(&format!("BEGIN IMMEDIATE; {migrations} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"))?;
        Ok(())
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
                                  next_prekey_id, next_signed_prekey_id, created_at)
             VALUES (1, ?1, ?2, ?3, ?4, 1, 1, ?5)",
            params![account.jid, account.device_id, account.registration_id, account.identity_key_pair, unix_now()],
        )?;
        Ok(())
    }

    /// When this device was created (seconds since 1970), if known.
    pub fn created_at(&self) -> Result<Option<i64>> {
        Ok(self.conn.query_row("SELECT created_at FROM account", [], |row| row.get(0)).optional()?.flatten())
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

    pub fn insert_prekey(&self, id: u32, record: &[u8], version: Version) -> Result<()> {
        self.conn.execute(
            "INSERT INTO prekeys (id, record, version) VALUES (?1, ?2, ?3)",
            params![id, record, version.to_db()],
        )?;
        Ok(())
    }

    /// An unused prekey's record. A used one keeps only who used it ([`Store::prekey_use`]).
    pub fn prekey(&self, id: u32, version: Version) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT record FROM prekeys WHERE id = ?1 AND version = ?2 AND used_at IS NULL",
                params![id, version.to_db()],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn prekey_use(&self, id: u32, version: Version) -> Result<Option<PreKeyUse>> {
        self.conn
            .query_row(
                "SELECT used_by_jid, used_by_device, used_ek FROM prekeys
                 WHERE id = ?1 AND version = ?2 AND used_at IS NOT NULL",
                params![id, version.to_db()],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<i64>>(1)?, row.get(2)?)),
            )
            .optional()?
            .map(|(jid, device, ephemeral_key)| {
                Ok(PreKeyUse {
                    jid: jid.unwrap_or_default(),
                    device_id: device_from_db(device.unwrap_or(0))?,
                    ephemeral_key,
                })
            })
            .transpose()
    }

    /// Marks a prekey as consumed by a sender's key exchange, identified by its ephemeral
    /// (OMEMO 0.3: base) key, and wipes the private key at once: forward secrecy for the
    /// exchange depends on it. What stays tells a replay of the same exchange from a new one.
    /// The marker is deleted once that sender's session is confirmed, or after the grace
    /// period.
    pub fn mark_prekey_used(
        &self,
        id: u32,
        version: Version,
        jid: &str,
        device_id: u32,
        ephemeral_key: &[u8],
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE prekeys SET record = x'', used_at = COALESCE(used_at, ?2), used_by_jid = ?3,
                                used_by_device = ?4, used_ek = ?5
             WHERE id = ?1 AND version = ?6",
            params![id, now, jid, device_id, ephemeral_key, version.to_db()],
        )?;
        Ok(())
    }

    pub fn delete_prekeys_used_by(&self, jid: &str, device_id: u32, version: Version) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM prekeys WHERE used_by_jid = ?1 AND used_by_device = ?2 AND version = ?3",
            params![jid, device_id, version.to_db()],
        )?)
    }

    pub fn delete_prekeys_used_before(&self, cutoff: i64) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM prekeys WHERE used_at IS NOT NULL AND used_at <= ?1", [cutoff])?)
    }

    pub fn unused_prekeys(&self, version: Version) -> Result<Vec<Vec<u8>>> {
        let mut statement =
            self.conn.prepare("SELECT record FROM prekeys WHERE used_at IS NULL AND version = ?1 ORDER BY id")?;
        let rows = statement.query_map([version.to_db()], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn unused_prekey_count(&self, version: Version) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM prekeys WHERE used_at IS NULL AND version = ?1",
            [version.to_db()],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    #[cfg(test)]
    pub fn prekey_count(&self, version: Version) -> Result<usize> {
        let count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM prekeys WHERE version = ?1", [version.to_db()], |row| row.get(0))?;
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
    pub fn insert_current_signed_prekey(&self, id: u32, record: &[u8], now: i64, version: Version) -> Result<()> {
        self.conn.execute(
            "UPDATE signed_prekeys SET superseded_at = ?1 WHERE superseded_at IS NULL AND version = ?2",
            params![now, version.to_db()],
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO signed_prekeys (id, record, created_at, version) VALUES (?1, ?2, ?3, ?4)",
            params![id, record, now, version.to_db()],
        )?;
        Ok(())
    }

    pub fn signed_prekey(&self, id: u32, version: Version) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT record FROM signed_prekeys WHERE id = ?1 AND version = ?2",
                params![id, version.to_db()],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn current_signed_prekey(&self, version: Version) -> Result<Option<CurrentSignedPreKey>> {
        Ok(self
            .conn
            .query_row(
                "SELECT record, created_at FROM signed_prekeys
                 WHERE superseded_at IS NULL AND version = ?1 ORDER BY created_at DESC, id DESC LIMIT 1",
                [version.to_db()],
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

    pub fn session_v2(&self, jid: &str, device_id: u32) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT record FROM sessions_v2 WHERE jid = ?1 AND device_id = ?2",
                params![jid, device_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn store_session_v2(&self, jid: &str, device_id: u32, record: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sessions_v2 (jid, device_id, record) VALUES (?1, ?2, ?3)
             ON CONFLICT (jid, device_id) DO UPDATE SET record = excluded.record",
            params![jid, device_id, record],
        )?;
        Ok(())
    }

    pub fn delete_session_v2(&self, jid: &str, device_id: u32) -> Result<()> {
        self.conn.execute("DELETE FROM sessions_v2 WHERE jid = ?1 AND device_id = ?2", params![jid, device_id])?;
        Ok(())
    }

    // Remote identities

    pub fn identity(&self, jid: &str, device_id: u32) -> Result<Option<IdentityRow>> {
        self.conn
            .query_row(
                "SELECT identity_key, trust, ed25519_key FROM identities WHERE jid = ?1 AND device_id = ?2",
                params![jid, device_id],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<Vec<u8>>>(2)?)),
            )
            .optional()?
            .map(|(identity_key, trust, ed25519_key)| {
                Ok(IdentityRow { device_id, identity_key, ed25519_key, trust: Trust::from_db(trust)? })
            })
            .transpose()
    }

    pub fn identities(&self, jid: &str) -> Result<Vec<IdentityRow>> {
        let mut statement = self.conn.prepare(
            "SELECT device_id, identity_key, trust, ed25519_key FROM identities WHERE jid = ?1
             ORDER BY first_seen, device_id",
        )?;
        let rows = statement.query_map([jid], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, i64>(2)?, row.get(3)?))
        })?;
        rows.map(|row| {
            let (device_id, identity_key, trust, ed25519_key) = row?;
            Ok(IdentityRow {
                device_id: device_from_db(device_id)?,
                identity_key,
                ed25519_key,
                trust: Trust::from_db(trust)?,
            })
        })
        .collect()
    }

    /// Records a new device's identity. An account keeps at most `max` devices: past that the
    /// oldest one that is neither verified nor distrusted goes, with its sessions (one without
    /// a session first), and when every one is a decision the new device is refused.
    pub fn insert_identity(
        &self,
        jid: &str,
        device_id: u32,
        identity_key: &[u8],
        trust: Trust,
        now: i64,
        max: usize,
    ) -> Result<()> {
        let count: i64 =
            self.conn.query_row("SELECT COUNT(*) FROM identities WHERE jid = ?1", [jid], |row| row.get(0))?;
        if usize::try_from(count).unwrap_or(usize::MAX) >= max {
            let oldest: Option<i64> = self
                .conn
                .query_row(
                    "SELECT device_id FROM identities i WHERE jid = ?1 AND trust IN (?2, ?3)
                     ORDER BY EXISTS (SELECT 1 FROM sessions s WHERE s.jid = i.jid AND s.device_id = i.device_id)
                           OR EXISTS (SELECT 1 FROM sessions_v2 s WHERE s.jid = i.jid AND s.device_id = i.device_id),
                              first_seen, device_id
                     LIMIT 1",
                    params![jid, Trust::Undecided.to_db(), Trust::BlindlyTrusted.to_db()],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(oldest) = oldest else { return Err(OmemoError::TooLarge("devices of one account")) };
            for table in ["identities", "sessions", "sessions_v2"] {
                self.conn
                    .execute(&format!("DELETE FROM {table} WHERE jid = ?1 AND device_id = ?2"), params![jid, oldest])?;
            }
        }
        self.conn.execute(
            "INSERT INTO identities (jid, device_id, identity_key, trust, first_seen)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![jid, device_id, identity_key, trust.to_db(), now],
        )?;
        Ok(())
    }

    pub fn set_identity_ed25519(&self, jid: &str, device_id: u32, ed25519_key: &[u8]) -> Result<()> {
        self.conn.execute(
            "UPDATE identities SET ed25519_key = ?3 WHERE jid = ?1 AND device_id = ?2",
            params![jid, device_id, ed25519_key],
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

    /// Remembers that a device speaks OMEMO 2: it is listed for it (`spoke` false) or sent
    /// OMEMO 2 (`spoke` true). Never forgets that it spoke, short of the per-account bound.
    pub fn mark_omemo2(&self, jid: &str, device_id: u32, spoke: bool, now: i64) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE omemo2_devices SET spoke = MAX(spoke, ?3) WHERE jid = ?1 AND device_id = ?2",
            params![jid, device_id, spoke],
        )?;
        if changed > 0 {
            return Ok(());
        }
        let count: i64 =
            self.conn.query_row("SELECT COUNT(*) FROM omemo2_devices WHERE jid = ?1", [jid], |row| row.get(0))?;
        if count >= MAX_OMEMO2_DEVICES_PER_ACCOUNT {
            self.conn.execute(
                "DELETE FROM omemo2_devices WHERE jid = ?1 AND device_id =
                    (SELECT device_id FROM omemo2_devices WHERE jid = ?1 ORDER BY spoke, since, device_id LIMIT 1)",
                [jid],
            )?;
        }
        self.conn.execute(
            "INSERT INTO omemo2_devices (jid, device_id, spoke, since) VALUES (?1, ?2, ?3, ?4)",
            params![jid, device_id, spoke, now],
        )?;
        Ok(())
    }

    /// Whether a device is known to speak OMEMO 2, and whether it was seen doing so.
    pub fn omemo2_mark(&self, jid: &str, device_id: u32) -> Result<Option<bool>> {
        Ok(self
            .conn
            .query_row(
                "SELECT spoke FROM omemo2_devices WHERE jid = ?1 AND device_id = ?2",
                params![jid, device_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The devices of an account known to speak OMEMO 2.
    pub fn omemo2_devices(&self, jid: &str) -> Result<Vec<u32>> {
        let mut statement =
            self.conn.prepare("SELECT device_id FROM omemo2_devices WHERE jid = ?1 ORDER BY device_id")?;
        let rows = statement.query_map([jid], |row| row.get::<_, i64>(0))?;
        rows.map(|row| device_from_db(row?)).collect()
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
        store.insert_prekey(1, b"kept", Version::V03).expect("inserts");
        store.insert_prekey(2, b"kept", Version::V2).expect("inserts");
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
    fn a_used_prekey_is_wiped_and_only_its_use_kept() {
        let store = store_with_account();
        store.insert_prekey(1, b"one", Version::V03).expect("inserts");
        store.insert_prekey(2, b"two", Version::V03).expect("inserts");
        store.mark_prekey_used(1, Version::V03, "bob@example.org", 9, b"base", 100).expect("marks");
        assert_eq!(store.unused_prekeys(Version::V03).expect("lists"), vec![b"two".to_vec()]);
        assert_eq!(store.prekey(1, Version::V03).expect("reads"), None);
        let record: Vec<u8> =
            store.conn.query_row("SELECT record FROM prekeys WHERE id = 1", [], |row| row.get(0)).expect("row");
        assert!(record.is_empty(), "the private key is gone from the database");
        let used = store.prekey_use(1, Version::V03).expect("reads").expect("used");
        assert_eq!((used.device_id, used.ephemeral_key), (9, Some(b"base".to_vec())));
        assert_eq!(store.delete_prekeys_used_by("bob@example.org", 8, Version::V03).expect("deletes"), 0);
        assert_eq!(store.delete_prekeys_used_by("bob@example.org", 9, Version::V03).expect("deletes"), 1);
        assert_eq!(store.prekey(1, Version::V03).expect("reads"), None);
    }

    #[test]
    fn each_version_has_its_own_prekeys_and_signed_prekeys() {
        let store = store_with_account();
        store.insert_prekey(1, b"old", Version::V03).expect("inserts");
        store.insert_prekey(2, b"new", Version::V2).expect("inserts");
        assert_eq!(store.prekey(1, Version::V2).expect("reads"), None, "an OMEMO 2 exchange can't use a 0.3 prekey");
        assert_eq!(store.unused_prekeys(Version::V2).expect("lists"), vec![b"new".to_vec()]);
        store.mark_prekey_used(2, Version::V2, "bob@example.org", 9, b"ek", 100).expect("marks");
        let used = store.prekey_use(2, Version::V2).expect("reads").expect("used");
        assert_eq!(
            (used.jid.as_str(), used.device_id, used.ephemeral_key),
            ("bob@example.org", 9, Some(b"ek".to_vec()))
        );
        store.insert_current_signed_prekey(1, b"0.3", 10, Version::V03).expect("inserts");
        store.insert_current_signed_prekey(2, b"2", 20, Version::V2).expect("inserts");
        assert_eq!(
            store.current_signed_prekey(Version::V03).expect("reads").map(|key| key.record),
            Some(b"0.3".to_vec())
        );
        assert_eq!(store.current_signed_prekey(Version::V2).expect("reads").map(|key| key.record), Some(b"2".to_vec()));
    }

    #[test]
    fn a_new_signed_prekey_supersedes_the_old_one_without_deleting_it() {
        let store = store_with_account();
        store.insert_current_signed_prekey(1, b"old", 10, Version::V03).expect("inserts");
        store.insert_current_signed_prekey(2, b"new", 20, Version::V03).expect("inserts");
        assert_eq!(
            store.current_signed_prekey(Version::V03).expect("reads").map(|key| key.record),
            Some(b"new".to_vec())
        );
        assert_eq!(store.signed_prekey(1, Version::V03).expect("reads"), Some(b"old".to_vec()));
        assert_eq!(store.delete_signed_prekeys_superseded_before(19).expect("deletes"), 0);
        assert_eq!(store.delete_signed_prekeys_superseded_before(20).expect("deletes"), 1);
        assert_eq!(store.signed_prekey(1, Version::V03).expect("reads"), None);
        assert_eq!(store.signed_prekey(2, Version::V03).expect("reads"), Some(b"new".to_vec()));
    }

    #[test]
    fn a_version_1_store_is_migrated_and_keeps_its_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("omemo.sqlite3");
        {
            let conn = Connection::open(&path).expect("opens");
            conn.execute_batch(&format!("{SCHEMA} PRAGMA user_version = 1;")).expect("creates version 1");
            conn.execute("INSERT INTO prekeys (id, record) VALUES (5, x'01')", []).expect("inserts");
            conn.execute(
                "INSERT INTO identities (jid, device_id, identity_key, trust, first_seen) VALUES ('b@x', 3, x'05', 2, 0)",
                [],
            )
            .expect("inserts");
        }
        let store = Store::open(&StoreLocation::Path(path)).expect("migrates");
        assert_eq!(store.prekey(5, Version::V03).expect("reads"), Some(vec![1]));
        let identity = store.identity("b@x", 3).expect("reads").expect("kept");
        assert_eq!((identity.trust, identity.ed25519_key), (Trust::Verified, None));
        assert_eq!(store.session_v2("b@x", 3).expect("reads"), None);
    }

    #[test]
    fn omemo_2_marks_only_grow_and_stay_bounded() {
        let store = store_with_account();
        assert_eq!(store.omemo2_mark("b@x", 1).expect("reads"), None);
        store.mark_omemo2("b@x", 1, false, 1).expect("marks");
        assert_eq!(store.omemo2_mark("b@x", 1).expect("reads"), Some(false));
        store.mark_omemo2("b@x", 1, true, 2).expect("marks");
        store.mark_omemo2("b@x", 1, false, 3).expect("marks");
        assert_eq!(store.omemo2_mark("b@x", 1).expect("reads"), Some(true), "having spoken OMEMO 2 sticks");
        for device in 2..=300 {
            store.mark_omemo2("b@x", device, false, 10).expect("marks");
        }
        let marked = store.omemo2_devices("b@x").expect("lists");
        assert_eq!(marked.len(), MAX_OMEMO2_DEVICES_PER_ACCOUNT as usize);
        assert!(marked.contains(&1), "a device that spoke OMEMO 2 is the last one forgotten");
    }

    #[test]
    fn a_version_2_store_gains_the_omemo_2_marks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("omemo.sqlite3");
        {
            let conn = Connection::open(&path).expect("opens");
            conn.execute_batch(&format!("{SCHEMA} {MIGRATION_2} PRAGMA user_version = 2;")).expect("creates version 2");
        }
        let store = Store::open(&StoreLocation::Path(path)).expect("migrates");
        assert_eq!(store.omemo2_devices("b@x").expect("reads"), Vec::<u32>::new());
    }

    #[test]
    fn a_new_store_knows_when_it_was_made_and_an_old_one_learns_it_while_it_can() {
        assert!(store_with_account().created_at().expect("reads").is_some_and(|at| at > 0));
        for (first_signed_prekey, expected) in [(1, Some(1_700_000_000)), (2, None)] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("omemo.sqlite3");
            {
                let conn = Connection::open(&path).expect("opens");
                conn.execute_batch(&format!("{SCHEMA} {MIGRATION_2} {MIGRATION_3} PRAGMA user_version = 3;"))
                    .expect("creates version 3");
                conn.execute(
                    "INSERT INTO account (id, jid, device_id, registration_id, identity_key_pair, next_prekey_id,
                        next_signed_prekey_id) VALUES (1, 'a@x', 5, 1, x'00', 1, 3)",
                    [],
                )
                .expect("account");
                conn.execute(
                    "INSERT INTO signed_prekeys (id, record, created_at) VALUES (?1, x'00', 1700000000)",
                    [first_signed_prekey],
                )
                .expect("signed prekey");
            }
            let store = Store::open(&StoreLocation::Path(path)).expect("migrates");
            assert_eq!(store.created_at().expect("reads"), expected);
        }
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
