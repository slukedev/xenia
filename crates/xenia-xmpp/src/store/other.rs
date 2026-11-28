//! Everything in the database besides messages: settings, roster, requests, blocklist,
//! bookmarks, archive cursors, avatars and the outbox.

use jid::BareJid;
use rusqlite::{Connection, OptionalExtension, params};

use crate::models::{Bookmark, Subscription, SubscriptionRequest};

/// The most devices remembered for one account's OMEMO device list.
pub(crate) const MAX_DEVICES_PER_ACCOUNT: usize = 64;
/// The most rooms' worth of occupant addresses kept per room.
const MAX_OCCUPANT_JIDS_PER_ROOM: i64 = 5_000;
/// The most capability sets cached.
const MAX_CAPS_CACHE: i64 = 1_000;

pub(crate) fn meta_get(c: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()
}

pub(crate) fn meta_set(c: &Connection, key: &str, value: Option<&str>) -> rusqlite::Result<()> {
    match value {
        Some(value) => c.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?,
        None => c.execute("DELETE FROM meta WHERE key = ?1", [key])?,
    };
    Ok(())
}

/// A roster item as stored (presence lives in memory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RosterRow {
    pub jid: String,
    pub name: Option<String>,
    pub subscription: Subscription,
    pub ask: bool,
    pub groups: Vec<String>,
    pub nickname: Option<String>,
    pub avatar_hash: Option<String>,
}

pub(crate) fn roster_upsert(c: &Connection, item: &RosterRow) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO roster (jid, name, subscription, ask, groups) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(jid) DO UPDATE SET name = excluded.name, subscription = excluded.subscription,
            ask = excluded.ask, groups = excluded.groups",
        params![item.jid, item.name, item.subscription.as_str(), item.ask, item.groups.join("\n")],
    )?;
    Ok(())
}

pub(crate) fn roster_remove(c: &Connection, jid: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM roster WHERE jid = ?1", [jid])?;
    Ok(())
}

/// Replaces the whole roster with a full one from the server.
pub(crate) fn roster_replace(c: &Connection, items: &[RosterRow]) -> rusqlite::Result<()> {
    let keep: Vec<&str> = items.iter().map(|i| i.jid.as_str()).collect();
    let existing: Vec<String> =
        c.prepare("SELECT jid FROM roster")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for jid in existing.iter().filter(|j| !keep.contains(&j.as_str())) {
        roster_remove(c, jid)?;
    }
    for item in items {
        roster_upsert(c, item)?;
    }
    Ok(())
}

pub(crate) fn roster_list(c: &Connection) -> rusqlite::Result<Vec<RosterRow>> {
    let mut stmt = c.prepare_cached(
        "SELECT jid, name, subscription, ask, groups, nickname, avatar_hash FROM roster ORDER BY jid",
    )?;
    stmt.query_map([], |r| {
        let groups: String = r.get(4)?;
        Ok(RosterRow {
            jid: r.get(0)?,
            name: r.get(1)?,
            subscription: Subscription::parse(&r.get::<_, String>(2)?),
            ask: r.get(3)?,
            groups: groups.split('\n').filter(|g| !g.is_empty()).map(str::to_owned).collect(),
            nickname: r.get(5)?,
            avatar_hash: r.get(6)?,
        })
    })?
    .collect()
}

pub(crate) fn roster_get(c: &Connection, jid: &str) -> rusqlite::Result<Option<RosterRow>> {
    Ok(roster_list(c)?.into_iter().find(|r| r.jid == jid))
}

pub(crate) fn roster_subscription(c: &Connection, jid: &str) -> rusqlite::Result<Option<Subscription>> {
    c.query_row("SELECT subscription FROM roster WHERE jid = ?1", [jid], |r| r.get::<_, String>(0))
        .optional()
        .map(|s| s.map(|s| Subscription::parse(&s)))
}

/// Records a contact's published nickname or avatar hash, for contacts and strangers alike.
pub(crate) fn set_profile(
    c: &Connection,
    jid: &str,
    nickname: Option<Option<&str>>,
    avatar_hash: Option<Option<&str>>,
) -> rusqlite::Result<bool> {
    let mut changed = 0;
    if let Some(nickname) = nickname {
        changed +=
            c.execute("UPDATE roster SET nickname = ?2 WHERE jid = ?1 AND nickname IS NOT ?2", params![jid, nickname])?;
    }
    if let Some(hash) = avatar_hash {
        changed += c.execute(
            "UPDATE roster SET avatar_hash = ?2 WHERE jid = ?1 AND avatar_hash IS NOT ?2",
            params![jid, hash],
        )?;
    }
    Ok(changed > 0)
}

pub(crate) fn request_add(c: &Connection, request: &SubscriptionRequest) -> rusqlite::Result<bool> {
    Ok(c.execute(
        "INSERT INTO subscription_requests (jid, nickname, received_ms) VALUES (?1, ?2, ?3)
         ON CONFLICT(jid) DO UPDATE SET nickname = COALESCE(excluded.nickname, nickname)",
        params![request.from.as_str(), request.nickname, request.received_ms],
    )? > 0)
}

pub(crate) fn request_remove(c: &Connection, jid: &str) -> rusqlite::Result<bool> {
    Ok(c.execute("DELETE FROM subscription_requests WHERE jid = ?1", [jid])? > 0)
}

pub(crate) fn requests(c: &Connection) -> rusqlite::Result<Vec<SubscriptionRequest>> {
    let mut stmt =
        c.prepare_cached("SELECT jid, nickname, received_ms FROM subscription_requests ORDER BY received_ms")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (jid, nickname, received_ms) = row?;
        if let Ok(from) = BareJid::new(&jid) {
            out.push(SubscriptionRequest { from, nickname, received_ms });
        }
    }
    Ok(out)
}

pub(crate) fn blocklist_replace(c: &Connection, jids: &[String]) -> rusqlite::Result<()> {
    c.execute("DELETE FROM blocklist", [])?;
    for jid in jids {
        c.execute("INSERT OR IGNORE INTO blocklist (jid) VALUES (?1)", [jid])?;
    }
    Ok(())
}

pub(crate) fn blocklist_change(c: &Connection, jids: &[String], blocked: bool) -> rusqlite::Result<()> {
    for jid in jids {
        if blocked {
            c.execute("INSERT OR IGNORE INTO blocklist (jid) VALUES (?1)", [jid])?;
        } else {
            c.execute("DELETE FROM blocklist WHERE jid = ?1", [jid])?;
        }
    }
    Ok(())
}

pub(crate) fn blocklist(c: &Connection) -> rusqlite::Result<Vec<String>> {
    c.prepare_cached("SELECT jid FROM blocklist ORDER BY jid")?.query_map([], |r| r.get(0))?.collect()
}

pub(crate) fn is_blocked(c: &Connection, jid: &str, domain: &str) -> rusqlite::Result<bool> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM blocklist WHERE jid = ?1 OR jid = ?2)", params![jid, domain], |r| r.get(0))
}

pub(crate) fn bookmarks_replace(c: &Connection, bookmarks: &[Bookmark]) -> rusqlite::Result<()> {
    c.execute("DELETE FROM bookmarks", [])?;
    for bookmark in bookmarks {
        bookmark_upsert(c, bookmark)?;
    }
    Ok(())
}

pub(crate) fn bookmark_upsert(c: &Connection, b: &Bookmark) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO bookmarks (jid, name, nick, autojoin) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(jid) DO UPDATE SET name = excluded.name, nick = excluded.nick, autojoin = excluded.autojoin",
        params![b.room.as_str(), b.name, b.nick, b.autojoin],
    )?;
    Ok(())
}

pub(crate) fn bookmark_remove(c: &Connection, jid: &str) -> rusqlite::Result<bool> {
    Ok(c.execute("DELETE FROM bookmarks WHERE jid = ?1", [jid])? > 0)
}

pub(crate) fn bookmarks(c: &Connection) -> rusqlite::Result<Vec<Bookmark>> {
    let mut stmt = c.prepare_cached("SELECT jid, name, nick, autojoin FROM bookmarks ORDER BY jid")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (jid, name, nick, autojoin) = row?;
        if let Ok(room) = BareJid::new(&jid) {
            out.push(Bookmark { room, name, nick, autojoin, password: None });
        }
    }
    Ok(out)
}

/// How far an archive (our own, or a room's) has been read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MamCursor {
    /// The newest archive id we have: catch-up starts after it.
    pub newest_id: Option<String>,
    /// The oldest: history further back starts before it.
    pub oldest_id: Option<String>,
    /// Paging back reached the archive's start.
    pub reached_start: bool,
}

pub(crate) fn mam_cursor(c: &Connection, archive: &str) -> rusqlite::Result<MamCursor> {
    Ok(c.query_row("SELECT newest_id, oldest_id, reached_start FROM mam_cursors WHERE archive = ?1", [archive], |r| {
        Ok(MamCursor { newest_id: r.get(0)?, oldest_id: r.get(1)?, reached_start: r.get(2)? })
    })
    .optional()?
    .unwrap_or_default())
}

pub(crate) fn mam_set_newest(c: &Connection, archive: &str, id: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO mam_cursors (archive, newest_id, oldest_id) VALUES (?1, ?2, ?2)
         ON CONFLICT(archive) DO UPDATE SET newest_id = excluded.newest_id, oldest_id = COALESCE(oldest_id, excluded.oldest_id)",
        params![archive, id],
    )?;
    Ok(())
}

pub(crate) fn mam_set_oldest(
    c: &Connection,
    archive: &str,
    id: Option<&str>,
    reached_start: bool,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO mam_cursors (archive, oldest_id, newest_id, reached_start) VALUES (?1, ?2, ?2, ?3)
         ON CONFLICT(archive) DO UPDATE SET oldest_id = COALESCE(excluded.oldest_id, oldest_id),
            reached_start = excluded.reached_start",
        params![archive, id, reached_start],
    )?;
    Ok(())
}

pub(crate) fn avatar_set(c: &Connection, jid: &str, hash: &str, mime: Option<&str>) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO avatars (jid, hash, mime) VALUES (?1, ?2, ?3)
         ON CONFLICT(jid) DO UPDATE SET hash = excluded.hash, mime = excluded.mime",
        params![jid, hash, mime],
    )?;
    c.execute("UPDATE roster SET avatar_hash = ?2 WHERE jid = ?1", params![jid, hash])?;
    Ok(())
}

pub(crate) fn avatar_get(c: &Connection, jid: &str) -> rusqlite::Result<Option<(String, Option<String>)>> {
    c.query_row("SELECT hash, mime FROM avatars WHERE jid = ?1", [jid], |r| Ok((r.get(0)?, r.get(1)?))).optional()
}

/// An account's published OMEMO device list, as last seen. `None` when it was never read.
pub(crate) fn device_list(c: &Connection, jid: &str) -> rusqlite::Result<Option<Vec<u32>>> {
    let text: Option<String> =
        c.query_row("SELECT devices FROM omemo_device_lists WHERE jid = ?1", [jid], |r| r.get(0)).optional()?;
    Ok(text.map(|t| t.split(',').filter_map(|d| d.parse().ok()).collect()))
}

/// Remembers an account's device list. Returns whether it changed.
pub(crate) fn set_device_list(c: &Connection, jid: &str, devices: &[u32], now_ms: i64) -> rusqlite::Result<bool> {
    let mut devices: Vec<u32> = devices.to_vec();
    devices.sort_unstable();
    devices.dedup();
    devices.truncate(MAX_DEVICES_PER_ACCOUNT);
    let text = devices.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let before: Option<String> =
        c.query_row("SELECT devices FROM omemo_device_lists WHERE jid = ?1", [jid], |r| r.get(0)).optional()?;
    c.execute(
        "INSERT INTO omemo_device_lists (jid, devices, updated_ms) VALUES (?1, ?2, ?3)
         ON CONFLICT(jid) DO UPDATE SET devices = excluded.devices, updated_ms = excluded.updated_ms",
        params![jid, text, now_ms],
    )?;
    Ok(before.as_deref() != Some(text.as_str()))
}

/// Remembers who is behind an occupant id in a room that shows real addresses, so archived
/// messages can be decrypted after they left.
pub(crate) fn set_occupant_jid(c: &Connection, room: &str, occupant_id: &str, jid: &str) -> rusqlite::Result<()> {
    let count: i64 = c.query_row("SELECT COUNT(*) FROM occupant_jids WHERE room = ?1", [room], |r| r.get(0))?;
    if count >= MAX_OCCUPANT_JIDS_PER_ROOM {
        return Ok(());
    }
    c.execute(
        "INSERT INTO occupant_jids (room, occupant_id, jid) VALUES (?1, ?2, ?3)
         ON CONFLICT(room, occupant_id) DO UPDATE SET jid = excluded.jid",
        params![room, occupant_id, jid],
    )?;
    Ok(())
}

pub(crate) fn occupant_jid(c: &Connection, room: &str, occupant_id: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT jid FROM occupant_jids WHERE room = ?1 AND occupant_id = ?2", params![room, occupant_id], |r| {
        r.get(0)
    })
    .optional()
}

/// A verified capability set (XEP-0115 `ver`), as its features.
pub(crate) fn caps_features(c: &Connection, ver: &str) -> rusqlite::Result<Option<Vec<String>>> {
    let text: Option<String> =
        c.query_row("SELECT features FROM caps_cache WHERE ver = ?1", [ver], |r| r.get(0)).optional()?;
    Ok(text.map(|t| t.split('\n').filter(|f| !f.is_empty()).map(str::to_owned).collect()))
}

pub(crate) fn set_caps_features(c: &Connection, ver: &str, features: &[String]) -> rusqlite::Result<()> {
    let count: i64 = c.query_row("SELECT COUNT(*) FROM caps_cache", [], |r| r.get(0))?;
    if count >= MAX_CAPS_CACHE {
        c.execute("DELETE FROM caps_cache WHERE rowid IN (SELECT rowid FROM caps_cache ORDER BY rowid LIMIT 100)", [])?;
    }
    c.execute(
        "INSERT INTO caps_cache (ver, features) VALUES (?1, ?2) ON CONFLICT(ver) DO UPDATE SET features = excluded.features",
        params![ver, features.join("\n")],
    )?;
    Ok(())
}

/// Every room this account has a conversation with, for cleaning up their stored passwords.
pub(crate) fn room_jids(c: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut rooms: Vec<String> = c
        .prepare("SELECT jid FROM conversations WHERE kind = 'group' UNION SELECT jid FROM bookmarks")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    rooms.sort();
    rooms.dedup();
    Ok(rooms)
}

/// A stanza waiting to be (re)sent until the server confirms it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutboxEntry {
    pub id: i64,
    pub message_row: Option<i64>,
    pub stanza: String,
    pub created_ms: i64,
}

pub(crate) fn outbox_add(c: &Connection, message_row: Option<i64>, stanza: &str, now_ms: i64) -> rusqlite::Result<i64> {
    c.execute(
        "INSERT INTO outbox (message_row, stanza, created_ms) VALUES (?1, ?2, ?3)",
        params![message_row, stanza, now_ms],
    )?;
    Ok(c.last_insert_rowid())
}

pub(crate) fn outbox_remove(c: &Connection, id: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
    Ok(())
}

pub(crate) fn outbox(c: &Connection) -> rusqlite::Result<Vec<OutboxEntry>> {
    c.prepare_cached("SELECT id, message_row, stanza, created_ms FROM outbox ORDER BY id")?
        .query_map([], |r| {
            Ok(OutboxEntry { id: r.get(0)?, message_row: r.get(1)?, stanza: r.get(2)?, created_ms: r.get(3)? })
        })?
        .collect()
}

/// Drops whatever the outbox holds for one message (before it's sent again).
pub(crate) fn outbox_remove_for_message(c: &Connection, message_row: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM outbox WHERE message_row = ?1", [message_row])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::schema;

    fn db() -> Connection {
        let mut c = Connection::open_in_memory().expect("opens");
        schema::open(&mut c).expect("migrates");
        c
    }

    fn item(jid: &str, subscription: Subscription) -> RosterRow {
        RosterRow {
            jid: jid.into(),
            name: None,
            subscription,
            ask: false,
            groups: vec!["Friends".into()],
            nickname: None,
            avatar_hash: None,
        }
    }

    #[test]
    fn a_full_roster_replaces_the_old_one() {
        let c = db();
        roster_upsert(&c, &item("a@x", Subscription::Both)).expect("ok");
        roster_upsert(&c, &item("b@x", Subscription::To)).expect("ok");
        roster_replace(&c, &[item("b@x", Subscription::Both), item("c@x", Subscription::None)]).expect("ok");
        let jids: Vec<String> = roster_list(&c).expect("ok").into_iter().map(|r| r.jid).collect();
        assert_eq!(jids, vec!["b@x", "c@x"]);
        assert_eq!(roster_subscription(&c, "b@x").expect("ok"), Some(Subscription::Both));
    }

    #[test]
    fn roster_updates_keep_profile_data() {
        let c = db();
        roster_upsert(&c, &item("a@x", Subscription::None)).expect("ok");
        set_profile(&c, "a@x", Some(Some("Ann")), None).expect("ok");
        roster_upsert(&c, &item("a@x", Subscription::Both)).expect("ok");
        assert_eq!(roster_get(&c, "a@x").expect("ok").and_then(|r| r.nickname).as_deref(), Some("Ann"));
    }

    #[test]
    fn mam_cursors_track_both_ends() {
        let c = db();
        assert_eq!(mam_cursor(&c, "me@x").expect("ok"), MamCursor::default());
        mam_set_newest(&c, "me@x", "5").expect("ok");
        mam_set_newest(&c, "me@x", "9").expect("ok");
        mam_set_oldest(&c, "me@x", Some("1"), true).expect("ok");
        let cursor = mam_cursor(&c, "me@x").expect("ok");
        assert_eq!(cursor.newest_id.as_deref(), Some("9"));
        assert_eq!(cursor.oldest_id.as_deref(), Some("1"));
        assert!(cursor.reached_start);
    }

    #[test]
    fn blocking_a_domain_blocks_its_users() {
        let c = db();
        blocklist_change(&c, &["spam.example".into()], true).expect("ok");
        assert!(is_blocked(&c, "bot@spam.example", "spam.example").expect("ok"));
        assert!(!is_blocked(&c, "a@x", "x").expect("ok"));
    }

    #[test]
    fn device_lists_report_changes_and_stay_bounded() {
        let c = db();
        assert_eq!(device_list(&c, "a@x").expect("ok"), None);
        assert!(set_device_list(&c, "a@x", &[3, 1, 3], 1).expect("ok"));
        assert!(!set_device_list(&c, "a@x", &[1, 3], 2).expect("ok"));
        assert_eq!(device_list(&c, "a@x").expect("ok"), Some(vec![1, 3]));
        let many: Vec<u32> = (0..500).collect();
        set_device_list(&c, "a@x", &many, 3).expect("ok");
        assert_eq!(device_list(&c, "a@x").expect("ok").map(|d| d.len()), Some(MAX_DEVICES_PER_ACCOUNT));
        assert!(set_device_list(&c, "b@x", &[], 4).expect("ok"));
        assert_eq!(device_list(&c, "b@x").expect("ok"), Some(Vec::new()), "an empty list is known, not unknown");
    }

    #[test]
    fn caps_and_occupants_round_trip() {
        let c = db();
        set_caps_features(&c, "sha-1:abc", &["urn:a".into(), "urn:b".into()]).expect("ok");
        assert_eq!(caps_features(&c, "sha-1:abc").expect("ok"), Some(vec!["urn:a".to_owned(), "urn:b".to_owned()]));
        set_occupant_jid(&c, "room@x", "occ1", "maya@x").expect("ok");
        assert_eq!(occupant_jid(&c, "room@x", "occ1").expect("ok").as_deref(), Some("maya@x"));
        assert_eq!(occupant_jid(&c, "other@x", "occ1").expect("ok"), None);
    }

    #[test]
    fn the_outbox_keeps_order() {
        let c = db();
        let first = outbox_add(&c, None, "<a/>", 1).expect("ok");
        outbox_add(&c, None, "<b/>", 2).expect("ok");
        outbox_remove(&c, first).expect("ok");
        let left: Vec<String> = outbox(&c).expect("ok").into_iter().map(|e| e.stanza).collect();
        assert_eq!(left, vec!["<b/>"]);
    }
}
