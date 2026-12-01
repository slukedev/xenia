//! Conversations and messages: inserting with deduplication, edits, retractions, reactions,
//! delivery and read state, and paged reads.

use std::collections::BTreeMap;

use jid::{BareJid, Jid};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{
    limits::MAX_REACTIONS_PER_SENDER,
    models::{
        Attachment, Conversation, ConversationKind, DeviceTrust, Message, MessageEncryption, MessageId, MessagePage,
        ReactionSummary, ReplyRef, Retraction, SendState, Sender,
    },
};

/// How many of my messages one read marker in a room may mark displayed: a marker for an old
/// message must not rewrite a whole history.
const MAX_ROOM_MARKER_ROWS: i64 = 100;

/// A message about to be stored, already validated and cleaned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NewMessage {
    pub outgoing: bool,
    pub sender_jid: Option<String>,
    pub sender_nick: Option<String>,
    pub occupant_id: Option<String>,
    pub message_id: Option<String>,
    pub origin_id: Option<String>,
    pub stanza_id: Option<String>,
    pub body: Option<String>,
    pub attachment: Option<Attachment>,
    pub timestamp_ms: i64,
    pub reply: Option<(String, Option<String>)>,
    pub send_state: Option<SendState>,
    pub encrypted: bool,
    pub markable: bool,
    /// Archived tombstone of a retracted message.
    pub retracted: Option<Retraction>,
    /// For encrypted messages: who sent it and whether it could be read.
    pub encryption: Option<MessageEncryption>,
    /// Only fold this into a message we already have; never store it as new. For a second
    /// copy of an encrypted message (OMEMO decrypts each message once), whose text we can't
    /// read again.
    pub merge_only: bool,
    /// For a message that failed to decrypt but may still: its stanza, to try again.
    pub retry: Option<String>,
    /// The stanza to try again came from a room's archive, where the room vouches for the
    /// sender's account.
    pub retry_archived: bool,
}

/// What storing a message did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stored {
    /// A message we didn't have.
    New(MessageId),
    /// We had it already; nothing changed.
    Duplicate(MessageId),
    /// We had it (our own, sent from here) and learned its server id or that the server has it.
    Merged(MessageId),
    /// Not stored: a `merge_only` message we didn't have.
    Skipped,
    /// Stored but not shown: sent before this device could read it.
    Hidden(MessageId),
}

impl Stored {
    pub fn id(self) -> Option<MessageId> {
        match self {
            Self::New(id) | Self::Duplicate(id) | Self::Merged(id) | Self::Hidden(id) => Some(id),
            Self::Skipped => None,
        }
    }
}

/// Who did something to a message, for checking they may.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Author {
    pub outgoing: bool,
    pub jid: Option<String>,
    pub nick: Option<String>,
    pub occupant_id: Option<String>,
}

/// How a message is referred to: by the sender's ids in one-to-one chats, by the room's
/// stanza-id in group chats (XEP-0424, 0444, 0461, 0333 all follow this).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefKind {
    SenderId,
    StanzaId,
}

impl RefKind {
    pub fn for_kind(kind: ConversationKind) -> Self {
        match kind {
            ConversationKind::Chat | ConversationKind::Private => Self::SenderId,
            ConversationKind::Group => Self::StanzaId,
        }
    }
}

struct RefRow {
    id: i64,
    outgoing: bool,
    sender_jid: Option<String>,
    sender_nick: Option<String>,
    occupant_id: Option<String>,
    retracted: bool,
    timestamp_ms: i64,
    encrypted: bool,
}

pub(crate) fn conversation_id(c: &Connection, jid: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row("SELECT id FROM conversations WHERE jid = ?1", [jid], |r| r.get(0)).optional()
}

pub(crate) fn conversation_kind(c: &Connection, jid: &str) -> rusqlite::Result<Option<ConversationKind>> {
    c.query_row("SELECT kind FROM conversations WHERE jid = ?1", [jid], |r| r.get::<_, String>(0))
        .optional()
        .map(|k| k.map(|k| ConversationKind::parse(&k)))
}

/// The conversation's row id, creating it if needed.
pub(crate) fn ensure_conversation(c: &Connection, jid: &str, kind: ConversationKind) -> rusqlite::Result<i64> {
    c.execute(
        "INSERT INTO conversations (jid, kind) VALUES (?1, ?2) ON CONFLICT(jid) DO NOTHING",
        params![jid, kind.as_str()],
    )?;
    c.query_row("SELECT id FROM conversations WHERE jid = ?1", [jid], |r| r.get(0))
}

/// Groups I was in when the last session ended, most recently active first, with my nickname.
pub(crate) fn joined_rooms(c: &Connection, limit: usize) -> rusqlite::Result<Vec<(String, Option<String>)>> {
    let mut stmt = c.prepare_cached(
        "SELECT jid, nick FROM conversations WHERE kind = ?1 AND joined = 1
         ORDER BY last_activity_ms DESC, id DESC LIMIT ?2",
    )?;
    stmt.query_map(params![ConversationKind::Group.as_str(), i64::try_from(limit).unwrap_or(i64::MAX)], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?
    .collect()
}

/// Lists groups (by address, with a name for new ones) before they're joined, so one that
/// can't be stays in the list.
pub(crate) fn list_rooms(c: &Connection, rooms: &[(String, Option<String>)]) -> rusqlite::Result<()> {
    for (jid, name) in rooms {
        if conversation_id(c, jid)?.is_none() {
            ensure_conversation(c, jid, ConversationKind::Group)?;
            if let Some(name) = name {
                set_conversation_fields(c, jid, Some(Some(name)), None, None, None)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn set_conversation_fields(
    c: &Connection,
    jid: &str,
    name: Option<Option<&str>>,
    subject: Option<Option<&str>>,
    nick: Option<Option<&str>>,
    joined: Option<bool>,
) -> rusqlite::Result<()> {
    if let Some(name) = name {
        c.execute("UPDATE conversations SET name = ?2 WHERE jid = ?1", params![jid, name])?;
    }
    if let Some(subject) = subject {
        c.execute("UPDATE conversations SET subject = ?2 WHERE jid = ?1", params![jid, subject])?;
    }
    if let Some(nick) = nick {
        c.execute("UPDATE conversations SET nick = ?2 WHERE jid = ?1", params![jid, nick])?;
    }
    if let Some(joined) = joined {
        c.execute("UPDATE conversations SET joined = ?2 WHERE jid = ?1", params![jid, joined])?;
    }
    Ok(())
}

pub(crate) fn set_archived(c: &Connection, jid: &str, archived: bool) -> rusqlite::Result<bool> {
    Ok(c.execute("UPDATE conversations SET archived = ?2 WHERE jid = ?1", params![jid, archived])? > 0)
}

/// The person's encryption choice for a conversation: `None` follows the default.
pub(crate) fn encryption_setting(c: &Connection, jid: &str) -> rusqlite::Result<Option<bool>> {
    Ok(c.query_row("SELECT encryption FROM conversations WHERE jid = ?1", [jid], |r| r.get::<_, Option<bool>>(0))
        .optional()?
        .flatten())
}

pub(crate) fn set_encryption_setting(c: &Connection, jid: &str, on: Option<bool>) -> rusqlite::Result<bool> {
    Ok(c.execute("UPDATE conversations SET encryption = ?2 WHERE jid = ?1", params![jid, on])? > 0)
}

/// Whether a room is members-only and shows real addresses, as last discovered.
pub(crate) fn room_private(c: &Connection, jid: &str) -> rusqlite::Result<Option<bool>> {
    Ok(c.query_row("SELECT room_private FROM conversations WHERE jid = ?1", [jid], |r| r.get::<_, Option<bool>>(0))
        .optional()?
        .flatten())
}

pub(crate) fn set_room_private(c: &Connection, jid: &str, private: bool) -> rusqlite::Result<()> {
    c.execute("UPDATE conversations SET room_private = ?2 WHERE jid = ?1", params![jid, private])?;
    Ok(())
}

/// A conversation's message with this stanza-id (its id in the archive), if stored.
pub(crate) fn message_by_stanza_id(
    c: &Connection,
    conversation: &str,
    stanza_id: &str,
) -> rusqlite::Result<Option<Message>> {
    let Some(conv) = conversation_id(c, conversation)? else { return Ok(None) };
    match find_by_stanza_id(c, conv, stanza_id)? {
        Some(id) => message(c, MessageId(id)),
        None => Ok(None),
    }
}

fn find_by_stanza_id(c: &Connection, conv: i64, stanza_id: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT id FROM messages WHERE conversation_id = ?1 AND stanza_id = ?2",
        params![conv, stanza_id],
        |r| r.get(0),
    )
    .optional()
}

/// One of our messages, as `insert_message` needs it: row id, stanza-id and send state.
struct OwnRow(i64, Option<String>, Option<i64>);

/// Our own message with this id (origin-id or id attribute).
fn find_own(c: &Connection, conv: i64, id: &str) -> rusqlite::Result<Option<OwnRow>> {
    c.query_row(
        "SELECT id, stanza_id, send_state FROM messages
         WHERE conversation_id = ?1 AND outgoing = 1 AND (origin_id = ?2 OR message_id = ?2)
         ORDER BY id DESC LIMIT 1",
        params![conv, id],
        |r| Ok(OwnRow(r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
}

/// Someone else's message with this id from the same sender.
fn find_theirs(c: &Connection, conv: i64, id: &str, m: &NewMessage) -> rusqlite::Result<Option<(i64, Option<String>)>> {
    c.query_row(
        "SELECT id, stanza_id FROM messages
         WHERE conversation_id = ?1 AND outgoing = 0 AND (origin_id = ?2 OR message_id = ?2)
           AND sender_jid IS ?3 AND sender_nick IS ?4
         ORDER BY id DESC LIMIT 1",
        params![conv, id, m.sender_jid, m.sender_nick],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// Whether this copy decrypted where the stored one didn't.
fn reads_better(c: &Connection, id: i64, m: &NewMessage) -> rusqlite::Result<bool> {
    let decrypted = m.encryption.is_some_and(|e| !e.failed) && (m.body.is_some() || m.attachment.is_some());
    if !decrypted {
        return Ok(false);
    }
    c.query_row("SELECT decryption_failed FROM messages WHERE id = ?1", [id], |r| r.get(0))
}

/// Fills in a stored message that failed to decrypt with a copy that did.
fn take_decrypted(c: &Connection, id: i64, m: &NewMessage) -> rusqlite::Result<Stored> {
    let attachment = m.attachment.as_ref();
    let (reply_id, reply_to) = match &m.reply {
        Some((id, to)) => (Some(id.as_str()), to.as_deref()),
        None => (None, None),
    };
    c.execute(
        "UPDATE messages SET body = ?2, attachment_url = ?3, attachment_name = ?4, attachment_mime = ?5,
            attachment_size = ?6, attachment_desc = ?7, reply_id = ?8, reply_to = ?9, sender_device = ?10,
            sender_trust = ?11, decryption_failed = 0, decryption_retry = NULL, hidden = 0,
            stanza_id = COALESCE(stanza_id, ?12)
         WHERE id = ?1",
        params![
            id,
            m.body,
            attachment.map(|a| a.url.as_str()),
            attachment.and_then(|a| a.name.as_deref()),
            attachment.and_then(|a| a.mime.as_deref()),
            attachment.and_then(|a| a.size).map(|s| s as i64),
            attachment.and_then(|a| a.description.as_deref()),
            reply_id,
            reply_to,
            m.encryption.and_then(|e| e.sender_device),
            m.encryption.and_then(|e| e.sender_trust).map(DeviceTrust::to_db),
            m.stanza_id,
        ],
    )?;
    Ok(Stored::Merged(MessageId(id)))
}

const DEVICE_SINCE: &str = "omemo_device_since_ms";

/// When this device's OMEMO identity was made, if known: nothing older was encrypted for it.
fn device_since_ms(c: &Connection) -> rusqlite::Result<Option<i64>> {
    Ok(super::meta_get(c, DEVICE_SINCE)?.and_then(|value| value.parse().ok()))
}

/// Records when this device's OMEMO identity was made, and hides what failed to decrypt from
/// before then: it never can be read here. Returns how many messages were hidden.
pub(crate) fn note_device_since(c: &Connection, since_ms: i64) -> rusqlite::Result<usize> {
    // Already hidden then, and everything stored since was hidden as it came.
    if device_since_ms(c)? == Some(since_ms) {
        return Ok(0);
    }
    super::meta_set(c, DEVICE_SINCE, Some(&since_ms.to_string()))?;
    c.execute(
        "UPDATE messages SET hidden = 1, decryption_retry = NULL
         WHERE decryption_failed = 1 AND hidden = 0 AND timestamp_ms < ?1",
        [since_ms],
    )
}

/// A stored message that failed to decrypt and is waiting to be tried again.
#[derive(Debug, Clone)]
pub(crate) struct PendingDecryption {
    pub id: MessageId,
    pub conversation: String,
    pub kind: ConversationKind,
    pub author: Author,
    pub stanza: String,
    /// The stanza came from the room's archive.
    pub archived: bool,
}

/// The messages waiting to be decrypted again, oldest first: sessions move forward in order.
pub(crate) fn pending_decryptions(c: &Connection, limit: usize) -> rusqlite::Result<Vec<PendingDecryption>> {
    let mut stmt = c.prepare_cached(
        "SELECT m.id, c.jid, c.kind, m.outgoing, m.sender_jid, m.sender_nick, m.occupant_id, m.decryption_retry,
            m.decryption_retry_archived
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE m.decryption_retry IS NOT NULL ORDER BY m.timestamp_ms, m.id LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit as i64], |r| {
        Ok(PendingDecryption {
            id: MessageId(r.get(0)?),
            conversation: r.get(1)?,
            kind: ConversationKind::parse(&r.get::<_, String>(2)?),
            author: Author { outgoing: r.get(3)?, jid: r.get(4)?, nick: r.get(5)?, occupant_id: r.get(6)? },
            stanza: r.get(7)?,
            archived: r.get(8)?,
        })
    })?;
    rows.collect()
}

/// Counts a failed retry; after `max` of them the message stays unreadable and isn't kept for
/// another. Returns whether it gave up.
pub(crate) fn note_decryption_attempt(c: &Connection, id: MessageId, max: i64) -> rusqlite::Result<bool> {
    c.execute(
        "UPDATE messages SET decryption_attempts = decryption_attempts + 1,
            decryption_retry = CASE WHEN decryption_attempts + 1 >= ?2 THEN NULL ELSE decryption_retry END
         WHERE id = ?1",
        params![id.0, max],
    )?;
    c.query_row("SELECT decryption_retry IS NULL FROM messages WHERE id = ?1", [id.0], |r| r.get(0))
}

/// The message can never be decrypted here: it isn't tried again.
pub(crate) fn give_up_decryption(c: &Connection, id: MessageId) -> rusqlite::Result<()> {
    c.execute("UPDATE messages SET decryption_retry = NULL WHERE id = ?1", [id.0])?;
    Ok(())
}

/// A retry found a correction, retraction or reaction behind the placeholder: that applied to
/// its target, and the placeholder goes.
pub(crate) fn remove_placeholder(c: &Connection, id: MessageId) -> rusqlite::Result<()> {
    c.execute("DELETE FROM messages WHERE id = ?1 AND decryption_failed = 1", [id.0])?;
    Ok(())
}

/// Removes the placeholder stored for an earlier copy of `m`, which turned out to change
/// another message. Returns it.
pub(crate) fn remove_placeholder_of(
    c: &Connection,
    conversation: &str,
    m: &NewMessage,
) -> rusqlite::Result<Option<MessageId>> {
    let Some(conv) = conversation_id(c, conversation)? else { return Ok(None) };
    let Some(id) = find_copy(c, conv, m)? else { return Ok(None) };
    let removed = c.execute("DELETE FROM messages WHERE id = ?1 AND decryption_failed = 1", [id])?;
    Ok((removed > 0).then_some(MessageId(id)))
}

/// A retry decrypted the message: its text, file, reply and sender replace the placeholder.
pub(crate) fn complete_decryption(c: &Connection, id: MessageId, m: &NewMessage) -> rusqlite::Result<()> {
    take_decrypted(c, id.0, m).map(|_| ())
}

/// The stored message this one is a copy of: by the archive's stanza-id first, then by the
/// sender's own ids. Two copies with different stanza-ids are different messages.
fn find_copy(c: &Connection, conv: i64, m: &NewMessage) -> rusqlite::Result<Option<i64>> {
    if let Some(stanza_id) = &m.stanza_id
        && let Some(id) = find_by_stanza_id(c, conv, stanza_id)?
    {
        return Ok(Some(id));
    }
    for wire_id in [m.origin_id.as_deref(), m.message_id.as_deref()].into_iter().flatten() {
        if m.outgoing {
            if let Some(OwnRow(id, ..)) = find_own(c, conv, wire_id)? {
                return Ok(Some(id));
            }
        } else if let Some((id, known_stanza_id)) = find_theirs(c, conv, wire_id, m)? {
            match (&known_stanza_id, &m.stanza_id) {
                (Some(a), Some(b)) if a != b => continue,
                _ => return Ok(Some(id)),
            }
        }
    }
    Ok(None)
}

/// Whether a message is stored already and was read: a copy of it needn't be decrypted again.
pub(crate) fn stored_readable(c: &Connection, conversation: &str, m: &NewMessage) -> rusqlite::Result<bool> {
    let Some(conv) = conversation_id(c, conversation)? else { return Ok(false) };
    match find_copy(c, conv, m)? {
        Some(id) => c.query_row("SELECT decryption_failed = 0 FROM messages WHERE id = ?1", [id], |r| r.get(0)),
        None => Ok(false),
    }
}

/// Stores a message unless we have it: by the archive's stanza-id first, then by the sender's
/// own ids (a carbon, the room's echo of what we sent, the archive's copy of a live message).
/// A copy that decrypted replaces a stored one that didn't.
pub(crate) fn insert_message(c: &Connection, conv: i64, m: &NewMessage) -> rusqlite::Result<Stored> {
    if let Some(stanza_id) = &m.stanza_id
        && let Some(id) = find_by_stanza_id(c, conv, stanza_id)?
    {
        if reads_better(c, id, m)? {
            return take_decrypted(c, id, m);
        }
        return Ok(Stored::Duplicate(MessageId(id)));
    }
    let sender_ids = [m.origin_id.as_deref(), m.message_id.as_deref()];
    for wire_id in sender_ids.into_iter().flatten() {
        if m.outgoing {
            if let Some(OwnRow(id, known_stanza_id, state)) = find_own(c, conv, wire_id)? {
                if reads_better(c, id, m)? {
                    return take_decrypted(c, id, m);
                }
                let state = state.map(SendState::from_db);
                let learns_stanza_id = known_stanza_id.is_none() && m.stanza_id.is_some();
                let now_acked = m.stanza_id.is_some() && matches!(state, Some(SendState::Pending | SendState::Sent));
                if !learns_stanza_id && !now_acked {
                    return Ok(Stored::Duplicate(MessageId(id)));
                }
                c.execute(
                    "UPDATE messages SET stanza_id = COALESCE(stanza_id, ?2), occupant_id = COALESCE(occupant_id, ?3),
                        send_state = CASE WHEN send_state IN (0, 1) THEN 2 ELSE send_state END
                     WHERE id = ?1",
                    params![id, m.stanza_id, m.occupant_id],
                )?;
                return Ok(Stored::Merged(MessageId(id)));
            }
        } else if let Some((id, known_stanza_id)) = find_theirs(c, conv, wire_id, m)? {
            // Different stanza-ids mean two messages that reused an id; keep both.
            match (&known_stanza_id, &m.stanza_id) {
                (Some(a), Some(b)) if a != b => continue,
                _ if reads_better(c, id, m)? => return take_decrypted(c, id, m),
                (None, Some(_)) => {
                    c.execute("UPDATE messages SET stanza_id = ?2 WHERE id = ?1", params![id, m.stanza_id])?;
                    return Ok(Stored::Duplicate(MessageId(id)));
                }
                _ => return Ok(Stored::Duplicate(MessageId(id))),
            }
        }
    }
    if m.merge_only {
        return Ok(Stored::Skipped);
    }
    let failed = m.encryption.is_some_and(|e| e.failed);
    let hidden = failed && device_since_ms(c)?.is_some_and(|since| m.timestamp_ms < since);
    let attachment = m.attachment.as_ref();
    let (reply_id, reply_to) = match &m.reply {
        Some((id, to)) => (Some(id.as_str()), to.as_deref()),
        None => (None, None),
    };
    let retracted = m.retracted.as_ref();
    c.execute(
        "INSERT INTO messages (conversation_id, outgoing, sender_jid, sender_nick, occupant_id, message_id, origin_id,
            stanza_id, body, attachment_url, attachment_name, attachment_mime, attachment_size, attachment_desc,
            timestamp_ms, reply_id, reply_to, send_state, encrypted, markable, retracted, moderated, retract_reason,
            sender_device, sender_trust, decryption_failed, decryption_retry, decryption_retry_archived, hidden)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23,
            ?24, ?25, ?26, ?27, ?28, ?29)",
        params![
            conv,
            m.outgoing,
            m.sender_jid,
            m.sender_nick,
            m.occupant_id,
            m.message_id,
            m.origin_id,
            m.stanza_id,
            if retracted.is_some() { None } else { m.body.as_deref() },
            attachment.map(|a| a.url.as_str()),
            attachment.and_then(|a| a.name.as_deref()),
            attachment.and_then(|a| a.mime.as_deref()),
            attachment.and_then(|a| a.size).map(|s| s as i64),
            attachment.and_then(|a| a.description.as_deref()),
            m.timestamp_ms,
            reply_id,
            reply_to,
            m.send_state.map(SendState::to_db),
            m.encrypted,
            m.markable,
            retracted.is_some(),
            retracted.is_some_and(|r| r.by_moderator),
            retracted.and_then(|r| r.reason.as_deref()),
            m.encryption.and_then(|e| e.sender_device),
            m.encryption.and_then(|e| e.sender_trust).map(DeviceTrust::to_db),
            failed,
            m.retry.as_deref().filter(|_| failed && !hidden),
            m.retry_archived,
            hidden,
        ],
    )?;
    let id = c.last_insert_rowid();
    if hidden {
        return Ok(Stored::Hidden(MessageId(id)));
    }
    c.execute(
        "UPDATE conversations SET last_activity_ms = MAX(last_activity_ms, ?2) WHERE id = ?1",
        params![conv, m.timestamp_ms],
    )?;
    if m.outgoing {
        // Writing a message means having read what came before it.
        c.execute(
            "UPDATE conversations SET last_read_ms = MAX(last_read_ms, ?2) WHERE id = ?1",
            params![conv, m.timestamp_ms],
        )?;
    }
    if let Some(stanza_id) = &m.stanza_id {
        read_on_arrival(c, conv, stanza_id, m.timestamp_ms)?;
    }
    Ok(Stored::New(MessageId(id)))
}

fn find_ref(c: &Connection, conv: i64, kind: RefKind, id: &str) -> rusqlite::Result<Option<RefRow>> {
    let sql = match kind {
        RefKind::StanzaId => {
            "SELECT id, outgoing, sender_jid, sender_nick, occupant_id, retracted, timestamp_ms, encrypted FROM messages
             WHERE conversation_id = ?1 AND stanza_id = ?2 ORDER BY id DESC LIMIT 1"
        }
        RefKind::SenderId => {
            "SELECT id, outgoing, sender_jid, sender_nick, occupant_id, retracted, timestamp_ms, encrypted FROM messages
             WHERE conversation_id = ?1 AND (message_id = ?2 OR origin_id = ?2) ORDER BY id DESC LIMIT 1"
        }
    };
    c.query_row(sql, params![conv, id], |r| {
        Ok(RefRow {
            id: r.get(0)?,
            outgoing: r.get(1)?,
            sender_jid: r.get(2)?,
            sender_nick: r.get(3)?,
            occupant_id: r.get(4)?,
            retracted: r.get(5)?,
            timestamp_ms: r.get(6)?,
            encrypted: r.get(7)?,
        })
    })
    .optional()
}

/// The message `id` refers to, if `author` wrote it. In rooms the occupant id decides when the
/// message has one: nicknames can change hands.
fn authored(
    c: &Connection,
    conv: i64,
    kind: ConversationKind,
    id: &str,
    author: &Author,
) -> rusqlite::Result<Option<RefRow>> {
    // Corrections reference the sender's own id even in rooms (XEP-0308).
    let row = match find_ref(c, conv, RefKind::for_kind(kind), id)? {
        Some(row) => Some(row),
        None if kind == ConversationKind::Group => find_ref(c, conv, RefKind::SenderId, id)?,
        None => None,
    };
    let Some(row) = row else { return Ok(None) };
    if row.outgoing != author.outgoing {
        return Ok(None);
    }
    let same = match kind {
        ConversationKind::Chat | ConversationKind::Private => row.outgoing || row.sender_jid == author.jid,
        ConversationKind::Group if row.outgoing => true,
        ConversationKind::Group => match (&row.occupant_id, &author.occupant_id) {
            (Some(a), Some(b)) => a == b,
            (Some(_), None) => false,
            (None, _) => row.sender_nick.is_some() && row.sender_nick == author.nick,
        },
    };
    Ok(same.then_some(row))
}

/// Applies a correction (XEP-0308) from the original author. Returns the message changed. A
/// correction in the clear never replaces an encrypted message's text.
pub(crate) fn apply_correction(
    c: &Connection,
    conv: i64,
    kind: ConversationKind,
    original_id: &str,
    author: &Author,
    body: &str,
    encrypted: bool,
) -> rusqlite::Result<Option<MessageId>> {
    let Some(row) = authored(c, conv, kind, original_id, author)? else { return Ok(None) };
    if row.retracted || (row.encrypted && !encrypted) {
        return Ok(None);
    }
    c.execute("UPDATE messages SET body = ?2, edited = 1 WHERE id = ?1", params![row.id, body])?;
    Ok(Some(MessageId(row.id)))
}

fn retract_row(c: &Connection, id: i64, moderated: bool, reason: Option<&str>) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE messages SET retracted = 1, moderated = ?2, retract_reason = ?3, body = NULL, attachment_url = NULL,
            attachment_name = NULL, attachment_mime = NULL, attachment_size = NULL, attachment_desc = NULL,
            reply_id = NULL, reply_to = NULL
         WHERE id = ?1",
        params![id, moderated, reason],
    )?;
    c.execute("DELETE FROM reactions WHERE message_id = ?1", [id])?;
    Ok(())
}

/// Applies a retraction (XEP-0424) from the original author.
pub(crate) fn apply_retraction(
    c: &Connection,
    conv: i64,
    kind: ConversationKind,
    id: &str,
    author: &Author,
) -> rusqlite::Result<Option<MessageId>> {
    let Some(row) = authored(c, conv, kind, id, author)? else { return Ok(None) };
    if row.retracted {
        return Ok(None);
    }
    retract_row(c, row.id, false, None)?;
    Ok(Some(MessageId(row.id)))
}

/// Applies a moderator's removal (XEP-0425), which only the room itself can announce.
pub(crate) fn apply_moderation(
    c: &Connection,
    conv: i64,
    stanza_id: &str,
    reason: Option<&str>,
) -> rusqlite::Result<Option<MessageId>> {
    let Some(row) = find_ref(c, conv, RefKind::StanzaId, stanza_id)? else { return Ok(None) };
    if row.retracted {
        return Ok(None);
    }
    retract_row(c, row.id, true, reason)?;
    Ok(Some(MessageId(row.id)))
}

/// Replaces one sender's reactions to a message (XEP-0444 sends the whole set each time).
pub(crate) fn set_reactions(
    c: &Connection,
    conv: i64,
    kind: ConversationKind,
    target: &str,
    sender: &str,
    own: bool,
    emojis: &[String],
) -> rusqlite::Result<Option<MessageId>> {
    let Some(row) = find_ref(c, conv, RefKind::for_kind(kind), target)? else { return Ok(None) };
    if row.retracted {
        return Ok(None);
    }
    c.execute("DELETE FROM reactions WHERE message_id = ?1 AND sender = ?2", params![row.id, sender])?;
    let mut insert =
        c.prepare_cached("INSERT OR IGNORE INTO reactions (message_id, sender, emoji, own) VALUES (?1, ?2, ?3, ?4)")?;
    for emoji in emojis.iter().take(MAX_REACTIONS_PER_SENDER) {
        insert.execute(params![row.id, sender, emoji, own])?;
    }
    Ok(Some(MessageId(row.id)))
}

/// A receipt (XEP-0184) for one of our messages.
pub(crate) fn mark_delivered(c: &Connection, conv: i64, id: &str) -> rusqlite::Result<Option<MessageId>> {
    let Some(row) = find_ref(c, conv, RefKind::SenderId, id)? else { return Ok(None) };
    if !row.outgoing {
        return Ok(None);
    }
    let changed = c.execute("UPDATE messages SET delivered = 1 WHERE id = ?1 AND delivered = 0", [row.id])?;
    Ok((changed > 0).then_some(MessageId(row.id)))
}

/// The other side read up to the message `id` refers to (XEP-0333): that and every earlier
/// message of ours count as read, and delivered.
pub(crate) fn mark_displayed_up_to(
    c: &Connection,
    conv: i64,
    kind: ConversationKind,
    id: &str,
) -> rusqlite::Result<Vec<MessageId>> {
    let Some(row) = find_ref(c, conv, RefKind::for_kind(kind), id)? else { return Ok(Vec::new()) };
    let limit = if kind == ConversationKind::Group { MAX_ROOM_MARKER_ROWS } else { -1 };
    let mut stmt = c.prepare_cached(
        "UPDATE messages SET displayed = 1, delivered = 1
         WHERE id IN (SELECT id FROM messages
            WHERE conversation_id = ?1 AND outgoing = 1 AND displayed = 0
              AND (timestamp_ms < ?2 OR (timestamp_ms = ?2 AND id <= ?3))
            ORDER BY timestamp_ms DESC, id DESC LIMIT ?4)
         RETURNING id",
    )?;
    stmt.query_map(params![conv, row.timestamp_ms, row.id, limit], |r| Ok(MessageId(r.get(0)?)))?.collect()
}

/// I read up to the message `id` refers to (here or on another device).
pub(crate) fn mark_read_up_to_ref(
    c: &Connection,
    conv: i64,
    kind: ConversationKind,
    id: &str,
) -> rusqlite::Result<bool> {
    let Some(row) = find_ref(c, conv, RefKind::for_kind(kind), id)? else { return Ok(false) };
    mark_read_up_to(c, conv, row.timestamp_ms)
}

pub(crate) fn mark_read_up_to(c: &Connection, conv: i64, timestamp_ms: i64) -> rusqlite::Result<bool> {
    Ok(c.execute(
        "UPDATE conversations SET last_read_ms = ?2 WHERE id = ?1 AND last_read_ms < ?2",
        params![conv, timestamp_ms],
    )? > 0)
}

/// The newest message from someone else that asked for read markers, with its reference id.
pub(crate) fn latest_markable(
    c: &Connection,
    conv: i64,
    kind: ConversationKind,
) -> rusqlite::Result<Option<(i64, String, Option<String>)>> {
    let column = match kind {
        ConversationKind::Chat | ConversationKind::Private => "COALESCE(message_id, origin_id)",
        ConversationKind::Group => "stanza_id",
    };
    let sql = format!(
        "SELECT timestamp_ms, {column}, sender_jid FROM messages
         WHERE conversation_id = ?1 AND outgoing = 0 AND {column} IS NOT NULL
         ORDER BY timestamp_ms DESC, id DESC LIMIT 1"
    );
    c.query_row(&sql, [conv], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()
}

pub(crate) fn latest_timestamp(c: &Connection, conv: i64) -> rusqlite::Result<Option<i64>> {
    c.query_row("SELECT MAX(timestamp_ms) FROM messages WHERE conversation_id = ?1", [conv], |r| r.get(0))
}

/// How far a conversation is read on the account's devices (XEP-0490): the stanza-id of the
/// last message read and the archive (`by`) that gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DisplayedRow {
    pub conversation: String,
    pub stanza_id: String,
    pub by: String,
    /// Read here; not on the server yet.
    pub dirty: bool,
}

fn displayed_from_row(r: &Row<'_>) -> rusqlite::Result<DisplayedRow> {
    Ok(DisplayedRow { conversation: r.get(0)?, stanza_id: r.get(1)?, by: r.get(2)?, dirty: r.get(3)? })
}

pub(crate) fn displayed(c: &Connection, conversation: &str) -> rusqlite::Result<Option<DisplayedRow>> {
    c.query_row(
        "SELECT conversation, stanza_id, by_jid, dirty FROM displayed WHERE conversation = ?1",
        [conversation],
        displayed_from_row,
    )
    .optional()
}

/// Read positions read here that haven't reached the server yet.
pub(crate) fn displayed_waiting(c: &Connection) -> rusqlite::Result<Vec<DisplayedRow>> {
    c.prepare_cached(
        "SELECT conversation, stanza_id, by_jid, dirty FROM displayed WHERE dirty = 1 ORDER BY conversation",
    )?
    .query_map([], displayed_from_row)?
    .collect()
}

fn displayed_set(c: &Connection, row: &DisplayedRow) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO displayed (conversation, stanza_id, by_jid, dirty) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(conversation) DO UPDATE SET stanza_id = excluded.stanza_id, by_jid = excluded.by_jid,
            dirty = excluded.dirty",
        params![row.conversation, row.stanza_id, row.by, row.dirty],
    )?;
    Ok(())
}

/// The server has `row`: settled, unless it was read further here meanwhile.
pub(crate) fn displayed_settled(c: &Connection, row: &DisplayedRow) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE displayed SET dirty = 0 WHERE conversation = ?1 AND stanza_id = ?2 AND by_jid = ?3",
        params![row.conversation, row.stanza_id, row.by],
    )?;
    Ok(())
}

/// When the message with this stanza-id arrived, if we have it.
fn stanza_time(c: &Connection, conv: i64, stanza_id: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT timestamp_ms FROM messages WHERE conversation_id = ?1 AND stanza_id = ?2",
        params![conv, stanza_id],
        |r| r.get(0),
    )
    .optional()
}

/// The conversation was read here up to its newest message: the newest one with a stanza-id
/// from `by` becomes its read position, to be sent to the server. `None` when that's no further
/// than the position already known.
pub(crate) fn read_here(
    c: &Connection,
    conv: i64,
    conversation: &str,
    by: &str,
) -> rusqlite::Result<Option<DisplayedRow>> {
    let newest: Option<(String, i64)> = c
        .query_row(
            "SELECT stanza_id, timestamp_ms FROM messages WHERE conversation_id = ?1 AND stanza_id IS NOT NULL
             ORDER BY timestamp_ms DESC, id DESC LIMIT 1",
            [conv],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((stanza_id, at)) = newest else { return Ok(None) };
    if let Some(known) = displayed(c, conversation)? {
        if known.stanza_id == stanza_id && known.by == by {
            return Ok(None);
        }
        // Already read further on another device.
        if stanza_time(c, conv, &known.stanza_id)?.is_some_and(|known_at| known_at >= at) {
            return Ok(None);
        }
    }
    let row = DisplayedRow { conversation: conversation.to_owned(), stanza_id, by: by.to_owned(), dirty: true };
    displayed_set(c, &row)?;
    Ok(Some(row))
}

/// Another device read the conversation up to `stanza_id` (from the archive `by`): everything up
/// to that message is read here too. The position is kept for when the message hasn't been
/// fetched yet. A position read further here and not yet sent stays. Returns whether the
/// conversation's read state changed.
pub(crate) fn read_elsewhere(c: &Connection, conversation: &str, stanza_id: &str, by: &str) -> rusqlite::Result<bool> {
    let conv = conversation_id(c, conversation)?;
    let at = match conv {
        Some(conv) => stanza_time(c, conv, stanza_id)?,
        None => None,
    };
    let keep_ours = match (displayed(c, conversation)?, conv) {
        (Some(ours), Some(conv)) if ours.dirty => match (stanza_time(c, conv, &ours.stanza_id)?, at) {
            (Some(ours_at), Some(theirs_at)) => ours_at >= theirs_at,
            (Some(_), None) => true,
            (None, _) => false,
        },
        _ => false,
    };
    if !keep_ours {
        let row = DisplayedRow {
            conversation: conversation.to_owned(),
            stanza_id: stanza_id.to_owned(),
            by: by.to_owned(),
            dirty: false,
        };
        displayed_set(c, &row)?;
    }
    match (conv, at) {
        (Some(conv), Some(at)) => mark_read_up_to(c, conv, at),
        _ => Ok(false),
    }
}

/// A message just stored that another device already read up to: everything up to it is read.
fn read_on_arrival(c: &Connection, conv: i64, stanza_id: &str, timestamp_ms: i64) -> rusqlite::Result<()> {
    let known: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM displayed d JOIN conversations c ON c.jid = d.conversation
            WHERE c.id = ?1 AND d.stanza_id = ?2)",
        params![conv, stanza_id],
        |r| r.get(0),
    )?;
    if known {
        mark_read_up_to(c, conv, timestamp_ms)?;
    }
    Ok(())
}

/// The conversation a message belongs to.
pub(crate) fn conversation_jid_of(c: &Connection, id: MessageId) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT c.jid FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE m.id = ?1",
        [id.0],
        |r| r.get(0),
    )
    .optional()
}

pub(crate) fn set_send_state(c: &Connection, id: MessageId, state: SendState) -> rusqlite::Result<bool> {
    // An acked message never goes back to sent or pending, and a refused one stays failed when
    // the server's acknowledgement of the stanza comes after its refusal.
    Ok(c.execute(
        "UPDATE messages SET send_state = ?2 WHERE id = ?1 AND (send_state IS NULL OR send_state NOT IN (2, 3) OR ?2 = 3)",
        params![id.0, state.to_db()],
    )? > 0)
}

/// Our message with this wire id, wherever it is (for errors the server bounces).
pub(crate) fn own_message_by_wire_id(c: &Connection, id: &str) -> rusqlite::Result<Option<(MessageId, String)>> {
    c.query_row(
        "SELECT m.id, c.jid FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE m.outgoing = 1 AND (m.message_id = ?1 OR m.origin_id = ?1) ORDER BY m.id DESC LIMIT 1",
        [id],
        |r| Ok((MessageId(r.get(0)?), r.get(1)?)),
    )
    .optional()
}

const MESSAGE_COLUMNS: &str =
    "m.id, c.jid, m.outgoing, m.sender_jid, m.sender_nick, m.occupant_id, m.body, m.attachment_url,
    m.attachment_name, m.attachment_mime, m.attachment_size, m.attachment_desc, m.timestamp_ms, m.edited, m.retracted,
    m.moderated, m.retract_reason, m.reply_id, m.reply_to, m.send_state, m.delivered, m.displayed, m.encrypted,
    m.message_id, m.origin_id, m.stanza_id, m.conversation_id, c.kind, m.sender_device, m.sender_trust,
    m.decryption_failed, m.decryption_retry IS NOT NULL";

fn parse_conversation_jid(text: &str, column: usize) -> rusqlite::Result<Jid> {
    Jid::new(text)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(e)))
}

fn message_from_row(r: &Row<'_>) -> rusqlite::Result<(Message, i64, ConversationKind)> {
    let parse_bare = |s: Option<String>| s.and_then(|s| BareJid::new(&s).ok());
    let conversation: String = r.get(1)?;
    let conversation = parse_conversation_jid(&conversation, 1)?;
    let encrypted: bool = r.get(22)?;
    let sender_device: Option<i64> = r.get(28)?;
    let sender_trust: Option<i64> = r.get(29)?;
    let failed: bool = r.get(30)?;
    let retrying: bool = r.get(31)?;
    let attachment = r.get::<_, Option<String>>(7)?.map(|url| -> rusqlite::Result<Attachment> {
        Ok(Attachment {
            url,
            name: r.get(8)?,
            mime: r.get(9)?,
            size: r.get::<_, Option<i64>>(10)?.map(|s| s.max(0) as u64),
            description: r.get(11)?,
        })
    });
    let retracted: bool = r.get(14)?;
    let reply_id: Option<String> = r.get(17)?;
    let message = Message {
        id: MessageId(r.get(0)?),
        conversation,
        is_outgoing: r.get(2)?,
        sender: Sender { jid: parse_bare(r.get(3)?), nick: r.get(4)?, occupant_id: r.get(5)? },
        body: r.get(6)?,
        attachment: attachment.transpose()?,
        timestamp_ms: r.get(12)?,
        is_edited: r.get(13)?,
        retraction: retracted
            .then(|| -> rusqlite::Result<Retraction> {
                Ok(Retraction { by_moderator: r.get(15)?, reason: r.get(16)? })
            })
            .transpose()?,
        reply_to: reply_id
            .map(|id| -> rusqlite::Result<ReplyRef> { Ok(ReplyRef { id, to: r.get(18)?, message: None }) })
            .transpose()?,
        reactions: Vec::new(),
        send_state: r.get::<_, Option<i64>>(19)?.map(SendState::from_db),
        delivered: r.get(20)?,
        displayed: r.get(21)?,
        encrypted,
        encryption: encrypted.then(|| MessageEncryption {
            sender_device: sender_device.and_then(|d| u32::try_from(d).ok()),
            sender_trust: sender_trust.and_then(DeviceTrust::from_db),
            failed,
            retrying: failed && retrying,
        }),
        message_id: r.get(23)?,
        origin_id: r.get(24)?,
        stanza_id: r.get(25)?,
    };
    let kind = ConversationKind::parse(&r.get::<_, String>(27)?);
    Ok((message, r.get(26)?, kind))
}

fn complete(c: &Connection, (mut message, conv, kind): (Message, i64, ConversationKind)) -> rusqlite::Result<Message> {
    let mut stmt = c.prepare_cached("SELECT emoji, sender, own FROM reactions WHERE message_id = ?1 ORDER BY rowid")?;
    let mut by_emoji: BTreeMap<String, ReactionSummary> = BTreeMap::new();
    let rows =
        stmt.query_map([message.id.0], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)))?;
    for row in rows {
        let (emoji, sender, own) = row?;
        let entry = by_emoji.entry(emoji.clone()).or_insert_with(|| ReactionSummary {
            emoji,
            count: 0,
            senders: Vec::new(),
            includes_me: false,
        });
        entry.count += 1;
        entry.includes_me |= own;
        entry.senders.push(sender);
    }
    message.reactions = by_emoji.into_values().collect();
    if let Some(reply) = message.reply_to.as_mut() {
        reply.message = find_ref(c, conv, RefKind::for_kind(kind), &reply.id)?.map(|r| MessageId(r.id));
    }
    Ok(message)
}

pub(crate) fn message(c: &Connection, id: MessageId) -> rusqlite::Result<Option<Message>> {
    let sql = format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE m.id = ?1"
    );
    let row = c.query_row(&sql, [id.0], message_from_row).optional()?;
    row.map(|row| complete(c, row)).transpose()
}

pub(crate) fn messages_by_id(c: &Connection, ids: &[MessageId]) -> rusqlite::Result<Vec<Message>> {
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        if let Some(message) = message(c, id)? {
            out.push(message);
        }
    }
    Ok(out)
}

/// Up to `limit` messages before `before` (or the newest), oldest first.
pub(crate) fn messages_page(
    c: &Connection,
    jid: &str,
    before: Option<MessageId>,
    limit: usize,
) -> rusqlite::Result<MessagePage> {
    let Some(conv) = conversation_id(c, jid)? else {
        return Ok(MessagePage { messages: Vec::new(), has_more_before: false });
    };
    let limit = limit.clamp(1, 500);
    let anchor = match before {
        Some(id) => c
            .query_row(
                "SELECT timestamp_ms, id FROM messages WHERE id = ?1 AND conversation_id = ?2",
                params![id.0, conv],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?,
        None => None,
    };
    let (ts, id) = anchor.unwrap_or((i64::MAX, i64::MAX));
    let sql = format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE m.conversation_id = ?1 AND m.hidden = 0
            AND (m.timestamp_ms < ?2 OR (m.timestamp_ms = ?2 AND m.id < ?3))
         ORDER BY m.timestamp_ms DESC, m.id DESC LIMIT ?4"
    );
    let mut stmt = c.prepare_cached(&sql)?;
    let rows: Vec<_> =
        stmt.query_map(params![conv, ts, id, (limit + 1) as i64], message_from_row)?.collect::<Result<_, _>>()?;
    let has_more_before = rows.len() > limit;
    let mut messages = rows.into_iter().take(limit).map(|row| complete(c, row)).collect::<Result<Vec<_>, _>>()?;
    messages.reverse();
    Ok(MessagePage { messages, has_more_before })
}

fn conversation_from_row(c: &Connection, r: &Row<'_>) -> rusqlite::Result<Conversation> {
    let conv: i64 = r.get(0)?;
    let jid: String = r.get(1)?;
    let jid = parse_conversation_jid(&jid, 1)?;
    let kind = ConversationKind::parse(&r.get::<_, String>(2)?);
    let last_read: i64 = r.get(8)?;
    let unread: i64 = c.query_row(
        "SELECT COUNT(*) FROM messages WHERE conversation_id = ?1 AND outgoing = 0 AND retracted = 0
            AND timestamp_ms > ?2 AND (body IS NOT NULL OR attachment_url IS NOT NULL)",
        params![conv, last_read],
        |r| r.get(0),
    )?;
    let last_id: Option<i64> = c
        .query_row(
            "SELECT id FROM messages WHERE conversation_id = ?1 AND hidden = 0
             ORDER BY timestamp_ms DESC, id DESC LIMIT 1",
            [conv],
            |r| r.get(0),
        )
        .optional()?;
    let name: Option<String> = r.get(3)?;
    let roster_name: Option<String> = r.get(10)?;
    Ok(Conversation {
        jid,
        kind,
        name: roster_name.or(name),
        last_message: last_id.map(|id| message(c, MessageId(id))).transpose()?.flatten(),
        unread_count: unread.clamp(0, u32::MAX as i64) as u32,
        last_read_ms: last_read,
        last_activity_ms: r.get(9)?,
        subject: r.get(4)?,
        nick: r.get(5)?,
        joined: r.get(6)?,
        archived: r.get(7)?,
    })
}

const CONVERSATION_SELECT: &str = "SELECT c.id, c.jid, c.kind, COALESCE(b.name, c.name), c.subject, c.nick, c.joined,
    c.archived, c.last_read_ms, c.last_activity_ms, r.name
    FROM conversations c LEFT JOIN roster r ON r.jid = c.jid AND c.kind = 'chat'
    LEFT JOIN bookmarks b ON b.jid = c.jid AND c.kind = 'group'";

/// Conversations, newest activity first.
pub(crate) fn conversations(c: &Connection, offset: usize, limit: usize) -> rusqlite::Result<Vec<Conversation>> {
    let sql = format!("{CONVERSATION_SELECT} ORDER BY c.last_activity_ms DESC, c.id DESC LIMIT ?1 OFFSET ?2");
    let mut stmt = c.prepare_cached(&sql)?;
    let mut rows = stmt.query(params![limit.clamp(1, 1000) as i64, offset as i64])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(conversation_from_row(c, row)?);
    }
    Ok(out)
}

pub(crate) fn conversation(c: &Connection, jid: &str) -> rusqlite::Result<Option<Conversation>> {
    let sql = format!("{CONVERSATION_SELECT} WHERE c.jid = ?1");
    let mut stmt = c.prepare_cached(&sql)?;
    let mut rows = stmt.query([jid])?;
    match rows.next()? {
        Some(row) => Ok(Some(conversation_from_row(c, row)?)),
        None => Ok(None),
    }
}

/// The oldest message's stanza-id in a conversation, to page the archive further back.
pub(crate) fn oldest_stanza_id(c: &Connection, conv: i64) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT stanza_id FROM messages WHERE conversation_id = ?1 AND stanza_id IS NOT NULL
         ORDER BY timestamp_ms ASC, id ASC LIMIT 1",
        [conv],
        |r| r.get(0),
    )
    .optional()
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

    fn stored_id(result: rusqlite::Result<Stored>) -> MessageId {
        result.expect("insert").id().expect("stored")
    }

    fn undecrypted(from: &str, id: &str, stanza_id: Option<&str>, retry: Option<&str>) -> NewMessage {
        let failed =
            MessageEncryption { sender_device: None, sender_trust: None, failed: true, retrying: retry.is_some() };
        NewMessage {
            body: None,
            encrypted: true,
            encryption: Some(failed),
            retry: retry.map(Into::into),
            ..incoming(from, id, stanza_id, "", 10)
        }
    }

    fn decrypted(from: &str, id: &str, stanza_id: Option<&str>, body: &str) -> NewMessage {
        let read = MessageEncryption { sender_device: Some(7), sender_trust: None, failed: false, retrying: false };
        NewMessage { encrypted: true, encryption: Some(read), ..incoming(from, id, stanza_id, body, 10) }
    }

    // A message that failed to decrypt live and then decrypted from the archive kept showing
    // the placeholder: the second copy counted as a duplicate.
    #[test]
    fn a_copy_that_decrypts_replaces_one_that_did_not() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let first =
            stored_id(insert_message(&c, conv, &undecrypted("bob@example.org", "m1", None, Some("<message/>"))));
        assert!(
            !stored_readable(&c, "bob@example.org", &incoming("bob@example.org", "m1", None, "", 10)).expect("reads")
        );
        let copy = decrypted("bob@example.org", "m1", Some("s1"), "hello");
        assert_eq!(insert_message(&c, conv, &copy).expect("insert"), Stored::Merged(first));
        let kept = message(&c, first).expect("read").expect("exists");
        assert_eq!(kept.body.as_deref(), Some("hello"));
        assert_eq!(kept.encryption.map(|e| (e.failed, e.retrying, e.sender_device)), Some((false, false, Some(7))));
        assert_eq!(kept.stanza_id.as_deref(), Some("s1"));
        assert!(pending_decryptions(&c, 10).expect("reads").is_empty(), "nothing left to retry");
        assert!(
            stored_readable(&c, "bob@example.org", &incoming("bob@example.org", "x", Some("s1"), "", 10))
                .expect("reads")
        );
        let again = undecrypted("bob@example.org", "m1", Some("s1"), None);
        assert_eq!(
            insert_message(&c, conv, &again).expect("insert"),
            Stored::Duplicate(first),
            "a failed copy changes nothing"
        );
        assert_eq!(message(&c, first).expect("read").expect("exists").body.as_deref(), Some("hello"));
    }

    // A new device showed a wall of unreadable bubbles for the history it found in the archive.
    #[test]
    fn what_failed_before_this_device_existed_is_kept_but_not_shown() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let mut early = undecrypted("bob@example.org", "m1", Some("s1"), Some("<message/>"));
        early.timestamp_ms = 5;
        let early = stored_id(insert_message(&c, conv, &early));
        let mut readable = decrypted("bob@example.org", "m2", Some("s2"), "hello");
        readable.timestamp_ms = 6;
        let readable = stored_id(insert_message(&c, conv, &readable));
        assert_eq!(note_device_since(&c, 8).expect("notes"), 1, "only the failed one");

        let mut late_old = undecrypted("bob@example.org", "m3", Some("s3"), None);
        late_old.timestamp_ms = 7;
        assert!(matches!(insert_message(&c, conv, &late_old).expect("insert"), Stored::Hidden(_)));
        let mut after = undecrypted("bob@example.org", "m4", Some("s4"), Some("<message/>"));
        after.timestamp_ms = 9;
        let after = stored_id(insert_message(&c, conv, &after));

        let page = messages_page(&c, "bob@example.org", None, 50).expect("page");
        assert_eq!(page.messages.iter().map(|m| m.id).collect::<Vec<_>>(), vec![readable, after]);
        assert_eq!(pending_decryptions(&c, 10).expect("reads").iter().map(|p| p.id).collect::<Vec<_>>(), vec![after]);
        assert!(message(&c, early).expect("read").is_some(), "kept");
        let copy = decrypted("bob@example.org", "m1", Some("s1"), "it was readable after all");
        assert_eq!(insert_message(&c, conv, &copy).expect("insert"), Stored::Merged(early));
        let page = messages_page(&c, "bob@example.org", None, 50).expect("page");
        assert_eq!(page.messages.first().map(|m| m.id), Some(early), "shown once it reads");
    }

    // Launching scanned every message for failed decryptions each time, to hide what it had
    // hidden already.
    #[test]
    fn noting_the_same_device_age_again_touches_nothing() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let mut early = undecrypted("bob@example.org", "m1", Some("s1"), Some("<message/>"));
        early.timestamp_ms = 5;
        stored_id(insert_message(&c, conv, &early));
        assert_eq!(note_device_since(&c, 8).expect("notes"), 1);
        // Unhidden behind its back: only a changed age looks again.
        c.execute("UPDATE messages SET hidden = 0", []).expect("updates");
        assert_eq!(note_device_since(&c, 8).expect("notes"), 0, "the same age changes nothing");
        assert_eq!(note_device_since(&c, 9).expect("notes"), 1, "a new identity hides again");
    }

    // A live room message's stanza was retried as if the room's archive vouched for it, so the
    // account named in it by whoever sent it was believed.
    #[test]
    fn a_kept_stanza_remembers_whether_the_archive_gave_it() {
        let c = db();
        let conv = ensure_conversation(&c, "room@rooms.example.org", ConversationKind::Group).expect("conv");
        let live = undecrypted("room@rooms.example.org", "m1", Some("s1"), Some("<message/>"));
        let archived = NewMessage {
            retry_archived: true,
            ..undecrypted("room@rooms.example.org", "m2", Some("s2"), Some("<message/>"))
        };
        let live = stored_id(insert_message(&c, conv, &live));
        let archived = stored_id(insert_message(&c, conv, &archived));
        let pending = pending_decryptions(&c, 10).expect("reads");
        let flags: Vec<_> = pending.iter().map(|p| (p.id, p.archived)).collect();
        assert_eq!(flags, vec![(live, false), (archived, true)]);
    }

    #[test]
    fn only_a_placeholder_is_removed_for_what_it_turned_out_to_be() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let placeholder =
            stored_id(insert_message(&c, conv, &undecrypted("bob@example.org", "m1", None, Some("<message/>"))));
        let readable = stored_id(insert_message(&c, conv, &decrypted("bob@example.org", "m2", None, "hi")));
        remove_placeholder(&c, placeholder).expect("removes");
        remove_placeholder(&c, readable).expect("refuses quietly");
        assert!(message(&c, placeholder).expect("reads").is_none());
        assert!(message(&c, readable).expect("reads").is_some());
    }

    #[test]
    fn a_failed_decryption_is_retried_a_few_times_then_reads_as_unreadable() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let id = stored_id(insert_message(&c, conv, &undecrypted("bob@example.org", "m1", None, Some("<message/>"))));
        let never = stored_id(insert_message(&c, conv, &undecrypted("bob@example.org", "m2", None, None)));
        let pending = pending_decryptions(&c, 10).expect("reads");
        assert_eq!(pending.iter().map(|p| (p.id, p.stanza.as_str())).collect::<Vec<_>>(), vec![(id, "<message/>")]);
        assert!(message(&c, id).expect("read").expect("exists").encryption.is_some_and(|e| e.retrying));
        assert!(message(&c, never).expect("read").expect("exists").encryption.is_some_and(|e| e.failed && !e.retrying));
        assert!(!note_decryption_attempt(&c, id, 2).expect("counts"));
        assert!(note_decryption_attempt(&c, id, 2).expect("counts"), "gave up after the second");
        assert!(pending_decryptions(&c, 10).expect("reads").is_empty());
        assert!(message(&c, id).expect("read").expect("exists").encryption.is_some_and(|e| e.failed && !e.retrying));
    }

    #[test]
    fn a_merge_only_copy_is_never_stored_new() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let mut replay = incoming("bob@example.org", "m1", Some("s1"), "fallback", 10);
        replay.merge_only = true;
        assert_eq!(insert_message(&c, conv, &replay).expect("insert"), Stored::Skipped);
        let first = stored_id(insert_message(&c, conv, &incoming("bob@example.org", "m1", None, "secret", 10)));
        assert_eq!(insert_message(&c, conv, &replay).expect("insert"), Stored::Duplicate(first));
        let kept = message(&c, first).expect("read").expect("exists");
        assert_eq!(kept.body.as_deref(), Some("secret"), "the first decryption's text stays");
    }

    #[test]
    fn room_markers_mark_a_bounded_number_of_messages() {
        let c = db();
        let conv = ensure_conversation(&c, "room@muc.example.org", ConversationKind::Group).expect("conv");
        for i in 0..150 {
            let mut m = outgoing(&format!("o{i}"), "x", i);
            m.stanza_id = Some(format!("s{i}"));
            insert_message(&c, conv, &m).expect("insert");
        }
        let marked = mark_displayed_up_to(&c, conv, ConversationKind::Group, "s149").expect("ok");
        assert_eq!(marked.len() as i64, MAX_ROOM_MARKER_ROWS);
    }

    #[test]
    fn encryption_details_round_trip() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let mut m = incoming("bob@example.org", "m1", None, "hi", 10);
        m.encrypted = true;
        m.encryption = Some(MessageEncryption {
            sender_device: Some(42),
            sender_trust: Some(DeviceTrust::Undecided),
            failed: false,
            retrying: false,
        });
        let id = stored_id(insert_message(&c, conv, &m));
        let stored = message(&c, id).expect("read").expect("exists");
        assert_eq!(stored.encryption, m.encryption);
        assert!(stored.encryption.is_some_and(|e| e.from_untrusted_device()));
    }

    #[test]
    fn private_conversations_keep_the_full_address() {
        let c = db();
        let conv = ensure_conversation(&c, "room@muc.example.org/maya", ConversationKind::Private).expect("conv");
        let mut m = incoming("room@muc.example.org/maya", "m1", None, "psst", 10);
        m.sender_nick = Some("maya".into());
        let id = stored_id(insert_message(&c, conv, &m));
        let stored = message(&c, id).expect("read").expect("exists");
        assert_eq!(stored.conversation.to_string(), "room@muc.example.org/maya");
        let listed = conversation(&c, "room@muc.example.org/maya").expect("read").expect("exists");
        assert_eq!(listed.kind, ConversationKind::Private);
    }

    fn incoming(from: &str, id: &str, stanza_id: Option<&str>, body: &str, ts: i64) -> NewMessage {
        NewMessage {
            sender_jid: Some(from.into()),
            message_id: Some(id.into()),
            stanza_id: stanza_id.map(Into::into),
            body: Some(body.into()),
            timestamp_ms: ts,
            markable: true,
            ..Default::default()
        }
    }

    fn outgoing(id: &str, body: &str, ts: i64) -> NewMessage {
        NewMessage {
            outgoing: true,
            sender_jid: Some("me@example.org".into()),
            message_id: Some(id.into()),
            origin_id: Some(id.into()),
            body: Some(body.into()),
            timestamp_ms: ts,
            send_state: Some(SendState::Pending),
            ..Default::default()
        }
    }

    #[test]
    fn the_same_stanza_id_is_stored_once() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let m = incoming("bob@example.org", "m1", Some("s1"), "hi", 10);
        assert!(matches!(insert_message(&c, conv, &m).expect("insert"), Stored::New(_)));
        assert!(matches!(insert_message(&c, conv, &m).expect("insert"), Stored::Duplicate(_)));
    }

    #[test]
    fn a_live_message_and_its_archived_copy_are_one() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let first = insert_message(&c, conv, &incoming("bob@example.org", "m1", None, "hi", 10)).expect("insert");
        let again = insert_message(&c, conv, &incoming("bob@example.org", "m1", Some("s1"), "hi", 10)).expect("insert");
        assert_eq!(again, first.id().map(Stored::Duplicate).expect("stored"));
        let stored = message(&c, first.id().expect("stored")).expect("read").expect("exists");
        assert_eq!(stored.stanza_id.as_deref(), Some("s1"));
    }

    #[test]
    fn the_same_id_from_someone_else_is_another_message() {
        let c = db();
        let conv = ensure_conversation(&c, "room@muc.example.org", ConversationKind::Group).expect("conv");
        let mut a = incoming("x@example.org", "m1", Some("s1"), "hi", 10);
        a.sender_nick = Some("a".into());
        let mut b = a.clone();
        b.sender_nick = Some("b".into());
        b.stanza_id = Some("s2".into());
        insert_message(&c, conv, &a).expect("insert");
        assert!(matches!(insert_message(&c, conv, &b).expect("insert"), Stored::New(_)));
    }

    #[test]
    fn our_own_echo_merges_and_acks() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let sent = insert_message(&c, conv, &outgoing("o1", "hi", 10)).expect("insert").id().expect("stored");
        let mut echo = outgoing("o1", "hi", 11);
        echo.stanza_id = Some("s9".into());
        echo.send_state = None;
        assert_eq!(insert_message(&c, conv, &echo).expect("insert"), Stored::Merged(sent));
        let stored = message(&c, sent).expect("read").expect("exists");
        assert_eq!(stored.send_state, Some(SendState::Acked));
        assert_eq!(stored.stanza_id.as_deref(), Some("s9"));
    }

    #[test]
    fn only_the_author_can_correct() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let id = stored_id(insert_message(&c, conv, &incoming("bob@example.org", "m1", None, "teh", 10)));
        let mallory = Author { jid: Some("mallory@example.org".into()), ..Default::default() };
        assert_eq!(
            apply_correction(&c, conv, ConversationKind::Chat, "m1", &mallory, "evil", false).expect("ok"),
            None
        );
        let bob = Author { jid: Some("bob@example.org".into()), ..Default::default() };
        assert_eq!(apply_correction(&c, conv, ConversationKind::Chat, "m1", &bob, "the", false).expect("ok"), Some(id));
        let stored = message(&c, id).expect("read").expect("exists");
        assert_eq!(stored.body.as_deref(), Some("the"));
        assert!(stored.is_edited);
    }

    #[test]
    fn i_cannot_correct_their_message_as_mine() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        insert_message(&c, conv, &incoming("bob@example.org", "m1", None, "hi", 10)).expect("insert");
        let me = Author { outgoing: true, ..Default::default() };
        assert_eq!(apply_correction(&c, conv, ConversationKind::Chat, "m1", &me, "x", false).expect("ok"), None);
    }

    // Anyone on the path can add a correction in the clear naming an encrypted message.
    #[test]
    fn a_correction_in_the_clear_cannot_replace_encrypted_text() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let mut secret = incoming("bob@example.org", "m1", None, "the secret", 10);
        secret.encrypted = true;
        let id = stored_id(insert_message(&c, conv, &secret));
        let bob = Author { jid: Some("bob@example.org".into()), ..Default::default() };
        assert_eq!(apply_correction(&c, conv, ConversationKind::Chat, "m1", &bob, "forged", false).expect("ok"), None);
        assert_eq!(message(&c, id).expect("read").expect("exists").body.as_deref(), Some("the secret"));
        assert_eq!(
            apply_correction(&c, conv, ConversationKind::Chat, "m1", &bob, "fixed", true).expect("ok"),
            Some(id)
        );
    }

    #[test]
    fn room_retractions_need_the_same_occupant_id() {
        let c = db();
        let conv = ensure_conversation(&c, "room@muc.example.org", ConversationKind::Group).expect("conv");
        let mut m = incoming("room@muc.example.org", "m1", Some("s1"), "hi", 10);
        m.sender_jid = None;
        m.sender_nick = Some("maya".into());
        m.occupant_id = Some("occ-maya".into());
        let id = stored_id(insert_message(&c, conv, &m));
        let impostor =
            Author { nick: Some("maya".into()), occupant_id: Some("occ-other".into()), ..Default::default() };
        assert_eq!(apply_retraction(&c, conv, ConversationKind::Group, "s1", &impostor).expect("ok"), None);
        let maya = Author { nick: Some("maya2".into()), occupant_id: Some("occ-maya".into()), ..Default::default() };
        assert_eq!(apply_retraction(&c, conv, ConversationKind::Group, "s1", &maya).expect("ok"), Some(id));
        let stored = message(&c, id).expect("read").expect("exists");
        assert!(stored.body.is_none());
        assert_eq!(stored.retraction, Some(Retraction { by_moderator: false, reason: None }));
    }

    #[test]
    fn reactions_replace_the_senders_set() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let id = stored_id(insert_message(&c, conv, &incoming("bob@example.org", "m1", None, "hi", 10)));
        set_reactions(&c, conv, ConversationKind::Chat, "m1", "bob@example.org", false, &["👍".into(), "🎉".into()])
            .expect("ok");
        set_reactions(&c, conv, ConversationKind::Chat, "m1", "bob@example.org", false, &["🎉".into()]).expect("ok");
        set_reactions(&c, conv, ConversationKind::Chat, "m1", "me", true, &["🎉".into()]).expect("ok");
        let stored = message(&c, id).expect("read").expect("exists");
        assert_eq!(stored.reactions.len(), 1);
        assert_eq!(stored.reactions[0].count, 2);
        assert!(stored.reactions[0].includes_me);
    }

    #[test]
    fn read_markers_cover_earlier_messages() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let a = stored_id(insert_message(&c, conv, &outgoing("o1", "one", 10)));
        let b = stored_id(insert_message(&c, conv, &outgoing("o2", "two", 20)));
        insert_message(&c, conv, &outgoing("o3", "three", 30)).expect("insert");
        let marked = mark_displayed_up_to(&c, conv, ConversationKind::Chat, "o2").expect("ok");
        assert_eq!(marked.len(), 2);
        assert!(marked.contains(&a) && marked.contains(&b));
    }

    #[test]
    fn unread_counts_follow_the_read_position() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        insert_message(&c, conv, &incoming("bob@example.org", "m1", None, "one", 10)).expect("insert");
        insert_message(&c, conv, &incoming("bob@example.org", "m2", None, "two", 20)).expect("insert");
        let before = conversation(&c, "bob@example.org").expect("read").expect("exists");
        assert_eq!(before.unread_count, 2);
        mark_read_up_to_ref(&c, conv, ConversationKind::Chat, "m1").expect("ok");
        let after = conversation(&c, "bob@example.org").expect("read").expect("exists");
        assert_eq!(after.unread_count, 1);
    }

    fn unread(c: &Connection, jid: &str) -> u32 {
        conversation(c, jid).expect("read").expect("exists").unread_count
    }

    #[test]
    fn reading_here_sets_a_position_to_send_once() {
        let c = db();
        let bob = "bob@example.org";
        let conv = ensure_conversation(&c, bob, ConversationKind::Chat).expect("conv");
        assert_eq!(read_here(&c, conv, bob, "me@example.org").expect("ok"), None, "nothing to point at");
        insert_message(&c, conv, &incoming(bob, "m1", Some("s1"), "one", 10)).expect("insert");
        insert_message(&c, conv, &incoming(bob, "m2", None, "no stanza-id", 20)).expect("insert");
        let position = read_here(&c, conv, bob, "me@example.org").expect("ok").expect("a position");
        assert_eq!((position.stanza_id.as_str(), position.by.as_str(), position.dirty), ("s1", "me@example.org", true));
        assert_eq!(displayed_waiting(&c).expect("ok"), vec![position.clone()]);
        assert_eq!(read_here(&c, conv, bob, "me@example.org").expect("ok"), None, "already there");

        // Sent: settled, unless it moved on meanwhile.
        insert_message(&c, conv, &incoming(bob, "m3", Some("s3"), "three", 30)).expect("insert");
        let further = read_here(&c, conv, bob, "me@example.org").expect("ok").expect("further");
        displayed_settled(&c, &position).expect("ok");
        assert_eq!(displayed_waiting(&c).expect("ok"), vec![further.clone()]);
        displayed_settled(&c, &further).expect("ok");
        assert!(displayed_waiting(&c).expect("ok").is_empty());
    }

    #[test]
    fn reading_elsewhere_reads_up_to_that_message_now_or_when_it_arrives() {
        let c = db();
        let bob = "bob@example.org";
        let conv = ensure_conversation(&c, bob, ConversationKind::Chat).expect("conv");
        insert_message(&c, conv, &incoming(bob, "m1", Some("s1"), "one", 10)).expect("insert");
        insert_message(&c, conv, &incoming(bob, "m2", Some("s2"), "two", 20)).expect("insert");
        insert_message(&c, conv, &incoming(bob, "m3", Some("s3"), "three", 30)).expect("insert");
        assert!(read_elsewhere(&c, bob, "s2", "me@example.org").expect("ok"));
        assert_eq!(unread(&c, bob), 1);
        assert!(!read_elsewhere(&c, bob, "s1", "me@example.org").expect("ok"), "never backwards");
        assert_eq!(unread(&c, bob), 1);

        // A message not fetched yet: read once it arrives, with everything before it.
        assert!(!read_elsewhere(&c, bob, "s5", "me@example.org").expect("ok"));
        insert_message(&c, conv, &incoming(bob, "m4", Some("s4"), "four", 40)).expect("insert");
        assert_eq!(unread(&c, bob), 2);
        insert_message(&c, conv, &incoming(bob, "m5", Some("s5"), "five", 50)).expect("insert");
        assert_eq!(unread(&c, bob), 0);
        insert_message(&c, conv, &incoming(bob, "m6", Some("s6"), "six", 60)).expect("insert");
        assert_eq!(unread(&c, bob), 1, "what comes after is new");

        // A conversation this device hasn't seen yet.
        assert!(!read_elsewhere(&c, "carol@example.org", "c1", "me@example.org").expect("ok"));
        let carol = ensure_conversation(&c, "carol@example.org", ConversationKind::Chat).expect("conv");
        insert_message(&c, carol, &incoming("carol@example.org", "n1", Some("c1"), "hi", 10)).expect("insert");
        assert_eq!(unread(&c, "carol@example.org"), 0);
    }

    #[test]
    fn a_position_read_further_here_waits_to_be_sent() {
        let c = db();
        let bob = "bob@example.org";
        let conv = ensure_conversation(&c, bob, ConversationKind::Chat).expect("conv");
        insert_message(&c, conv, &incoming(bob, "m1", Some("s1"), "one", 10)).expect("insert");
        insert_message(&c, conv, &incoming(bob, "m2", Some("s2"), "two", 20)).expect("insert");
        let ours = read_here(&c, conv, bob, "me@example.org").expect("ok").expect("a position");
        read_elsewhere(&c, bob, "s1", "me@example.org").expect("ok");
        assert_eq!(displayed(&c, bob).expect("ok"), Some(ours), "an older position doesn't replace ours");
        insert_message(&c, conv, &incoming(bob, "m3", Some("s3"), "three", 30)).expect("insert");
        read_elsewhere(&c, bob, "s3", "me@example.org").expect("ok");
        let theirs = displayed(&c, bob).expect("ok").expect("a position");
        assert_eq!((theirs.stanza_id.as_str(), theirs.dirty), ("s3", false), "a newer one does");
        assert_eq!(read_here(&c, conv, bob, "me@example.org").expect("ok"), None, "nothing newer to send");
    }

    #[test]
    fn pages_go_back_in_time() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        for i in 0..5 {
            insert_message(&c, conv, &incoming("bob@example.org", &format!("m{i}"), None, &format!("{i}"), i))
                .expect("insert");
        }
        let newest = messages_page(&c, "bob@example.org", None, 2).expect("page");
        let bodies: Vec<_> = newest.messages.iter().filter_map(|m| m.body.clone()).collect();
        assert_eq!(bodies, vec!["3", "4"]);
        assert!(newest.has_more_before);
        let older = messages_page(&c, "bob@example.org", Some(newest.messages[0].id), 10).expect("page");
        let bodies: Vec<_> = older.messages.iter().filter_map(|m| m.body.clone()).collect();
        assert_eq!(bodies, vec!["0", "1", "2"]);
        assert!(!older.has_more_before);
    }

    #[test]
    fn acked_messages_stay_acked() {
        let c = db();
        let conv = ensure_conversation(&c, "bob@example.org", ConversationKind::Chat).expect("conv");
        let id = stored_id(insert_message(&c, conv, &outgoing("o1", "hi", 10)));
        set_send_state(&c, id, SendState::Acked).expect("ok");
        set_send_state(&c, id, SendState::Sent).expect("ok");
        assert_eq!(message(&c, id).expect("read").expect("exists").send_state, Some(SendState::Acked));
    }

    #[test]
    fn a_refusal_outlasts_a_late_acknowledgement() {
        let c = db();
        let conv = ensure_conversation(&c, "room@rooms.example.org", ConversationKind::Group).expect("conv");
        let id = stored_id(insert_message(&c, conv, &outgoing("o1", "hi", 10)));
        set_send_state(&c, id, SendState::Failed).expect("ok");
        set_send_state(&c, id, SendState::Acked).expect("ok");
        assert_eq!(message(&c, id).expect("read").expect("exists").send_state, Some(SendState::Failed));
    }
}
