//! The database layout, as numbered migrations. `PRAGMA user_version` says how many ran; each
//! runs once, in its own transaction, so a crash leaves the database at a known version.

use rusqlite::Connection;

const MIGRATIONS: &[&str] = &[
    // 1: everything the first version keeps.
    "CREATE TABLE meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    CREATE TABLE roster (
        jid TEXT PRIMARY KEY,
        name TEXT,
        subscription TEXT NOT NULL DEFAULT 'none',
        ask INTEGER NOT NULL DEFAULT 0,
        groups TEXT NOT NULL DEFAULT '',
        nickname TEXT,
        avatar_hash TEXT
    );
    CREATE TABLE subscription_requests (
        jid TEXT PRIMARY KEY,
        nickname TEXT,
        received_ms INTEGER NOT NULL
    );
    CREATE TABLE blocklist (
        jid TEXT PRIMARY KEY
    );
    CREATE TABLE conversations (
        id INTEGER PRIMARY KEY,
        jid TEXT NOT NULL UNIQUE,
        kind TEXT NOT NULL,
        name TEXT,
        subject TEXT,
        nick TEXT,
        joined INTEGER NOT NULL DEFAULT 0,
        archived INTEGER NOT NULL DEFAULT 0,
        last_read_ms INTEGER NOT NULL DEFAULT 0,
        last_activity_ms INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE messages (
        id INTEGER PRIMARY KEY,
        conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        outgoing INTEGER NOT NULL,
        sender_jid TEXT,
        sender_nick TEXT,
        occupant_id TEXT,
        message_id TEXT,
        origin_id TEXT,
        stanza_id TEXT,
        body TEXT,
        attachment_url TEXT,
        attachment_name TEXT,
        attachment_mime TEXT,
        attachment_size INTEGER,
        attachment_desc TEXT,
        timestamp_ms INTEGER NOT NULL,
        edited INTEGER NOT NULL DEFAULT 0,
        retracted INTEGER NOT NULL DEFAULT 0,
        moderated INTEGER NOT NULL DEFAULT 0,
        retract_reason TEXT,
        reply_id TEXT,
        reply_to TEXT,
        send_state INTEGER,
        delivered INTEGER NOT NULL DEFAULT 0,
        displayed INTEGER NOT NULL DEFAULT 0,
        encrypted INTEGER NOT NULL DEFAULT 0,
        markable INTEGER NOT NULL DEFAULT 0
    );
    CREATE UNIQUE INDEX messages_by_stanza_id ON messages(conversation_id, stanza_id) WHERE stanza_id IS NOT NULL;
    CREATE INDEX messages_by_origin_id ON messages(conversation_id, origin_id) WHERE origin_id IS NOT NULL;
    CREATE INDEX messages_by_message_id ON messages(conversation_id, message_id) WHERE message_id IS NOT NULL;
    CREATE INDEX messages_by_time ON messages(conversation_id, timestamp_ms, id);
    CREATE TABLE reactions (
        message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        sender TEXT NOT NULL,
        emoji TEXT NOT NULL,
        own INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (message_id, sender, emoji)
    );
    CREATE TABLE outbox (
        id INTEGER PRIMARY KEY,
        message_row INTEGER REFERENCES messages(id) ON DELETE CASCADE,
        stanza TEXT NOT NULL,
        created_ms INTEGER NOT NULL
    );
    CREATE TABLE mam_cursors (
        archive TEXT PRIMARY KEY,
        newest_id TEXT,
        oldest_id TEXT,
        reached_start INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE bookmarks (
        jid TEXT PRIMARY KEY,
        name TEXT,
        nick TEXT,
        autojoin INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE avatars (
        jid TEXT PRIMARY KEY,
        hash TEXT NOT NULL,
        mime TEXT
    );",
    // 2: end-to-end encryption, peer capabilities, and real addresses behind room occupant ids.
    "ALTER TABLE conversations ADD COLUMN encryption INTEGER;
    ALTER TABLE conversations ADD COLUMN room_private INTEGER;
    ALTER TABLE messages ADD COLUMN sender_device INTEGER;
    ALTER TABLE messages ADD COLUMN sender_trust INTEGER;
    ALTER TABLE messages ADD COLUMN decryption_failed INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE omemo_device_lists (
        jid TEXT PRIMARY KEY,
        devices TEXT NOT NULL,
        updated_ms INTEGER NOT NULL
    );
    CREATE TABLE occupant_jids (
        room TEXT NOT NULL,
        occupant_id TEXT NOT NULL,
        jid TEXT NOT NULL,
        PRIMARY KEY (room, occupant_id)
    );
    CREATE TABLE caps_cache (
        ver TEXT PRIMARY KEY,
        features TEXT NOT NULL
    );",
    // 3: group invitations kept until they're answered (then kept `answered` by their archive
    // id, so the archive's copy doesn't bring one back), and how conversations are marked
    // (pinned, their order, marked unread) as synced through our private PEP node. `dirty`
    // rows changed here and haven't reached the server yet.
    "CREATE TABLE room_invites (
        room TEXT PRIMARY KEY,
        inviter TEXT NOT NULL,
        reason TEXT,
        received_ms INTEGER NOT NULL,
        archive_id TEXT,
        answered INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE marks (
        conversation TEXT PRIMARY KEY,
        pinned INTEGER NOT NULL DEFAULT 0,
        pin_order REAL,
        unread INTEGER NOT NULL DEFAULT 0,
        dirty INTEGER NOT NULL DEFAULT 0
    );",
    // 4: how far each conversation is read on any device of the account (XEP-0490): the
    // stanza-id of the last message read, by the archive that gave it. `dirty` rows were read
    // here and haven't reached the server yet. A row can name a message not fetched yet; it's
    // applied when the message arrives.
    "CREATE TABLE displayed (
        conversation TEXT PRIMARY KEY,
        stanza_id TEXT NOT NULL,
        by_jid TEXT NOT NULL,
        dirty INTEGER NOT NULL DEFAULT 0
    );",
    // 5: OMEMO 2 device lists (`urn:xmpp:omemo:2:devices`), kept apart from the OMEMO 0.3 ones.
    "CREATE TABLE omemo2_device_lists (
        jid TEXT PRIMARY KEY,
        devices TEXT NOT NULL,
        updated_ms INTEGER NOT NULL
    );",
    // 6: a message that failed to decrypt but may still (its session can arrive after it)
    // keeps its stanza until it's tried again, at most a few times.
    "ALTER TABLE messages ADD COLUMN decryption_retry TEXT;
    ALTER TABLE messages ADD COLUMN decryption_attempts INTEGER NOT NULL DEFAULT 0;",
    // 7: messages that can never be read here because they were sent before this device's
    // OMEMO identity existed. They stay stored (a later fix needs no refetch) but aren't shown.
    "ALTER TABLE messages ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0;",
    // 8: whether a message kept to decrypt again came from a room's archive: only there does
    // the room vouch for the sender's account in the stanza. Rows kept before count as live.
    "ALTER TABLE messages ADD COLUMN decryption_retry_archived INTEGER NOT NULL DEFAULT 0;",
];

/// The newest schema version this build knows.
pub(crate) const VERSION: usize = MIGRATIONS.len();

/// Sets the connection up and brings the schema to [`VERSION`].
pub(crate) fn open(conn: &mut Connection) -> rusqlite::Result<()> {
    // WAL lets the app's reads run while a sync writes; NORMAL is durable enough with WAL.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    migrate(conn)
}

pub(crate) fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let current: usize = conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?.try_into().unwrap_or(0);
    if current > VERSION {
        return Err(rusqlite::Error::InvalidQuery);
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (index + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_bring_a_new_database_to_the_latest_version() {
        let mut conn = Connection::open_in_memory().expect("opens");
        open(&mut conn).expect("migrates");
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).expect("reads");
        assert_eq!(version as usize, VERSION);
    }

    #[test]
    fn migrating_twice_changes_nothing() {
        let mut conn = Connection::open_in_memory().expect("opens");
        open(&mut conn).expect("migrates");
        conn.execute("INSERT INTO meta (key, value) VALUES ('k', 'v')", []).expect("inserts");
        migrate(&mut conn).expect("migrates again");
        let value: String = conn.query_row("SELECT value FROM meta WHERE key = 'k'", [], |r| r.get(0)).expect("kept");
        assert_eq!(value, "v");
    }

    #[test]
    fn a_newer_database_is_refused() {
        let mut conn = Connection::open_in_memory().expect("opens");
        conn.pragma_update(None, "user_version", (VERSION + 1) as i64).expect("sets");
        assert!(migrate(&mut conn).is_err());
    }
}
