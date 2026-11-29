//! Messages, both ways: carbons (XEP-0280), stanza-ids (0359), receipts (0184), markers (0333),
//! chat states (0085), corrections (0308), retractions (0424), moderation (0425), reactions
//! (0444), replies (0461 with 0428 fallbacks), files (0066, 0447, 0454), private messages in
//! rooms (0045 §7.5) and OMEMO (0384, see [`crate::omemo`]).
//!
//! Every incoming message is hostile until checked: carbons only from our own account, archive
//! results only from the archive asked (checked in `connection`), edits and retractions only from
//! whoever wrote the original, moderation only from the room itself.

use std::{collections::BTreeMap, sync::Arc};

use jid::{BareJid, Jid};
use minidom::Element;
use tokio_xmpp::stanzastream::StanzaStage;
use xmpp_parsers::{
    carbons,
    chatstates::ChatState as WireChatState,
    delay::Delay,
    displayed_markers::{Displayed, Markable},
    message::{Id, Lang, Message, MessageType},
    message_correct::Replace,
    muc::user::MucUser,
    ns,
    occupant_id::OccupantId,
    oob::Oob,
    reactions::{Reaction, Reactions},
    receipts::{Received as ReceiptReceived, Request as ReceiptRequest},
    stanza_id::{OriginId, StanzaId},
};

use crate::{
    XmppAccount,
    account::Inner,
    connection::settled,
    error::{Result, XmppError},
    limits::{
        MAX_REACTIONS_PER_SENDER, MAX_SUBJECT_CHARS, checked_url, clean_body, clean_id, clean_line, clean_reaction,
    },
    models::{
        Attachment, ChatState, Conversation, ConversationJid, ConversationKind, Message as Record, MessageEncryption,
        MessageId, MessagePage, SendState, XmppEvent,
    },
    omemo::{self, Decoded},
    payloads::{
        Fallback, FallbackRange, NS_FALLBACK, NS_REPLY, NS_RETRACT, NoStoreHint, Reply, Retract, Retracted, StoreHint,
        strip_fallback,
    },
    store::{self, Author, NewMessage, Stored},
    util::{from_xml, has_payload, new_id, now_ms, payload, sane_timestamp, to_xml},
};

/// Read markers go to rooms up to this size: in bigger ones they'd be noise for everyone.
const MAX_MARKER_ROOM_OCCUPANTS: usize = 50;

/// Where a message reached us from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Origin {
    Live,
    /// A copy of what another of our devices sent.
    CarbonSent,
    /// A copy of what another of our devices received.
    CarbonReceived,
    /// An archive result: `archive` is the room (`None` for our own archive), `id` its archive id.
    Archive {
        archive: Option<BareJid>,
        id: String,
    },
}

/// What processing messages changed, gathered so a whole archive page makes one event each.
#[derive(Debug, Default)]
pub(crate) struct Effects {
    pub added: BTreeMap<String, Vec<MessageId>>,
    pub updated: BTreeMap<String, Vec<MessageId>>,
    pub removed: BTreeMap<String, Vec<MessageId>>,
    pub conversations: bool,
}

impl Effects {
    fn add(&mut self, conversation: &str, id: MessageId) {
        self.added.entry(conversation.to_owned()).or_default().push(id);
        self.conversations = true;
    }

    fn remove(&mut self, conversation: &str, id: MessageId) {
        self.removed.entry(conversation.to_owned()).or_default().push(id);
        self.conversations = true;
    }

    fn update(&mut self, conversation: &str, id: MessageId) {
        let ids = self.updated.entry(conversation.to_owned()).or_default();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
}

/// Sends the gathered events, with the records.
pub(crate) async fn emit_effects(inner: &Inner, effects: Effects) {
    for (conversation, ids) in effects.added {
        let Ok(jid) = Jid::new(&conversation) else { continue };
        if let Ok(messages) = inner.store.call(move |c| store::messages_by_id(c, &ids)).await {
            inner.emit(XmppEvent::MessagesAdded { conversation: jid, messages });
        }
    }
    for (conversation, ids) in effects.updated {
        let Ok(jid) = Jid::new(&conversation) else { continue };
        if let Ok(messages) = inner.store.call(move |c| store::messages_by_id(c, &ids)).await {
            inner.emit(XmppEvent::MessagesUpdated { conversation: jid, messages });
        }
    }
    for (conversation, ids) in effects.removed {
        let Ok(jid) = Jid::new(&conversation) else { continue };
        inner.emit(XmppEvent::MessagesRemoved { conversation: jid, ids });
    }
    if effects.conversations {
        inner.emit(XmppEvent::ConversationsChanged);
    }
}

pub(crate) async fn handle_message(inner: &Arc<Inner>, mut message: Message) {
    let carbon_received = payload::<carbons::Received>(&message.payloads, "received", ns::CARBONS);
    let carbon_sent = payload::<carbons::Sent>(&message.payloads, "sent", ns::CARBONS);
    if carbon_received.is_some() || carbon_sent.is_some() {
        // Only our own server, speaking for our account, may hand us copies (XEP-0280 §11).
        let from_self = message.from.as_ref().is_some_and(|f| f.resource().is_none() && f.to_bare() == *inner.me());
        if !from_self {
            tracing::warn!("dropping a carbon that didn't come from our own account");
            return;
        }
        let (forwarded, origin) = match (carbon_received, carbon_sent) {
            (Some(r), _) => (r.forwarded, Origin::CarbonReceived),
            (None, Some(s)) => (s.forwarded, Origin::CarbonSent),
            (None, None) => return,
        };
        // Private messages in a room belong to the device that joined it (XEP-0280 §6,
        // XEP-0045 §7.5): a copy elsewhere has no room to answer in.
        if has_payload(&forwarded.message.payloads, "x", ns::MUC_USER) {
            return;
        }
        let delay = forwarded.delay.as_ref().map(|d| d.stamp.0.timestamp_millis());
        let mut effects = Effects::default();
        process(inner, forwarded.message, delay, origin, &mut effects).await;
        emit_effects(inner, effects).await;
        return;
    }
    if message.payloads.iter().any(|p| p.is("event", ns::PUBSUB_EVENT)) {
        crate::pep::handle_event(inner, &message).await;
        return;
    }
    if crate::muc::handle_invite(inner, &mut message, crate::muc::InviteOrigin::Live).await {
        return;
    }
    crate::muc::handle_config_change(inner, &message);
    let mut effects = Effects::default();
    process(inner, message, None, Origin::Live, &mut effects).await;
    emit_effects(inner, effects).await;
}

/// Who a message is from and which conversation it belongs to.
struct Context {
    conversation: Jid,
    kind: ConversationKind,
    author: Author,
    /// The other side's address (for receipts): bare in one-to-one, the room or the occupant
    /// otherwise.
    peer: Jid,
    /// The sender's real account, for OMEMO: ours for our own messages; in rooms, when known.
    sender_account: Option<BareJid>,
}

/// Whether `jid` is a room we know (in it now, or have a conversation with).
pub(crate) async fn is_room(inner: &Inner, jid: &BareJid) -> bool {
    if inner.rt().rooms.contains_key(jid) {
        return true;
    }
    let key = jid.to_string();
    matches!(inner.store.call(move |c| store::conversation_kind(c, &key)).await, Ok(Some(ConversationKind::Group)))
}

/// The real account behind a room occupant: from the room's presence, else the occupant id seen
/// before, else what an archived message of a non-anonymous room says.
async fn room_sender_account(
    inner: &Inner,
    room: &BareJid,
    nick: Option<&str>,
    occupant_id: Option<&str>,
    message: &Message,
    archived: bool,
) -> Option<BareJid> {
    let from_presence = {
        let rt = inner.rt();
        let state = rt.rooms.get(room);
        state.and_then(|s| match (occupant_id, nick) {
            (Some(oid), _) => {
                s.occupants.values().find(|o| o.occupant_id.as_deref() == Some(oid)).and_then(|o| o.jid.clone())
            }
            (None, Some(nick)) => s.occupants.get(nick).and_then(|o| o.jid.clone()),
            (None, None) => None,
        })
    };
    if from_presence.is_some() {
        return from_presence;
    }
    if let Some(oid) = occupant_id {
        let (key, oid) = (room.to_string(), oid.to_owned());
        if let Ok(Some(jid)) = inner.store.call(move |c| store::occupant_jid(c, &key, &oid)).await {
            return BareJid::new(&jid).ok();
        }
    }
    if archived {
        let user = payload::<MucUser>(&message.payloads, "x", ns::MUC_USER)?;
        return user.items.first().and_then(|i| i.jid.as_ref()).map(|j| j.to_bare());
    }
    None
}

async fn resolve(inner: &Inner, message: &Message, origin: &Origin) -> Option<Context> {
    let me = inner.me().clone();
    if message.type_ == MessageType::Groupchat {
        let from = message.from.as_ref()?;
        let room = from.to_bare();
        if let Origin::Archive { archive, .. } = origin
            && archive.as_ref() != Some(&room)
        {
            return None;
        }
        let (known, nick, my_occupant_id) = {
            let rt = inner.rt();
            match rt.rooms.get(&room) {
                Some(state) => (true, Some(state.nick.clone()), state.my_occupant_id.clone()),
                None => (false, None, None),
            }
        };
        let nick = match nick {
            Some(nick) => Some(nick),
            None => {
                let key = room.to_string();
                let conv = inner.store.call(move |c| store::conversation(c, &key)).await.ok().flatten();
                match conv {
                    Some(conv) if conv.kind == ConversationKind::Group => conv.nick,
                    _ if known => None,
                    // Group messages from rooms we're not in are noise or spoofing.
                    _ => return None,
                }
            }
        };
        let sender_nick = from.resource().map(|r| r.as_str().to_owned());
        let occupant_id =
            payload::<OccupantId>(&message.payloads, "occupant-id", ns::OID).and_then(|o| clean_id(&o.id));
        let outgoing = match (&my_occupant_id, &occupant_id) {
            (Some(mine), Some(theirs)) => mine == theirs,
            _ => sender_nick.is_some() && sender_nick == nick,
        };
        let sender_account = if outgoing {
            Some(me.clone())
        } else {
            let archived = matches!(origin, Origin::Archive { .. });
            room_sender_account(inner, &room, sender_nick.as_deref(), occupant_id.as_deref(), message, archived).await
        };
        return Some(Context {
            conversation: Jid::from(room.clone()),
            kind: ConversationKind::Group,
            author: Author { outgoing, jid: outgoing.then(|| me.to_string()), nick: sender_nick, occupant_id },
            peer: Jid::from(room),
            sender_account,
        });
    }
    let (peer, outgoing) = match origin {
        Origin::CarbonSent => (message.to.clone()?, true),
        Origin::CarbonReceived | Origin::Live => (message.from.clone()?, false),
        Origin::Archive { archive: None, .. } => {
            let from = message.from.clone()?;
            if from.to_bare() == me { (message.to.clone()?, true) } else { (from, false) }
        }
        // A room's archive holds the room's messages only.
        Origin::Archive { archive: Some(_), .. } => return None,
    };
    let bare = peer.to_bare();
    if is_room(inner, &bare).await {
        // Private messages through a room: their own conversation per occupant. Copies from our
        // other devices are left alone (XEP-0280 §6).
        let nick = peer.resource()?.as_str().to_owned();
        if matches!(origin, Origin::CarbonSent | Origin::CarbonReceived) {
            return None;
        }
        let occupant_id =
            payload::<OccupantId>(&message.payloads, "occupant-id", ns::OID).and_then(|o| clean_id(&o.id));
        return Some(Context {
            conversation: peer.clone(),
            kind: ConversationKind::Private,
            author: Author {
                outgoing,
                jid: Some(if outgoing { me.to_string() } else { peer.to_string() }),
                nick: (!outgoing).then_some(nick),
                occupant_id: occupant_id.filter(|_| !outgoing),
            },
            peer,
            sender_account: outgoing.then_some(me),
        });
    }
    Some(Context {
        conversation: Jid::from(bare.clone()),
        kind: ConversationKind::Chat,
        author: Author {
            outgoing,
            jid: Some(if outgoing { me.to_string() } else { bare.to_string() }),
            nick: None,
            occupant_id: None,
        },
        peer: Jid::from(bare.clone()),
        sender_account: Some(if outgoing { me } else { bare }),
    })
}

/// The text of a message, after decryption, and what decryption said.
#[derive(Debug, Default)]
struct Body {
    text: Option<String>,
    encrypted: bool,
    encryption: Option<MessageEncryption>,
    /// A second copy of an encrypted message: fold into the stored one, never store anew.
    merge_only: bool,
    /// What an OMEMO 2 envelope for this device protects (`omemo::PROTECTED`): those elements
    /// count only from there, never from beside the encryption. Empty when the envelope
    /// couldn't be read (again).
    protected: Option<Vec<Element>>,
}

impl Body {
    fn failed(&self) -> bool {
        self.encryption.is_some_and(|e| e.failed)
    }

    /// Where the elements that change what a message says (corrections, replies, retractions,
    /// reactions) are read from: the envelope for OMEMO 2, the stanza otherwise, and nowhere
    /// for a message that didn't decrypt.
    fn elements<'a>(&'a self, stanza: &'a [Element]) -> &'a [Element] {
        match &self.protected {
            _ if self.failed() => &[],
            Some(protected) => protected,
            None => stanza,
        }
    }
}

/// What reading a message's body gave.
enum BodyOutcome {
    Body(Body),
    /// A key-transport message: nothing to show.
    Nothing,
    /// Refused (a body over the limit).
    Refused,
}

/// Decrypts the message when it's encrypted, then reads its body with reply fallbacks taken out.
/// `known` and `repair` as for [`omemo::decrypt`].
async fn read_body(inner: &Arc<Inner>, message: &mut Message, cx: &Context, known: bool, repair: bool) -> BodyOutcome {
    let mut body = Body::default();
    if omemo::is_encrypted(message) {
        body.encrypted = true;
        let group = cx.kind == ConversationKind::Group;
        let to = if group || cx.author.outgoing { cx.conversation.to_bare() } else { inner.me().clone() };
        let addressing = omemo::Addressing { to, group };
        let (decoded, enveloped) = match &cx.sender_account {
            Some(sender)
                if group && !cx.author.outgoing && !omemo::listed_by_its_account(inner, sender, message).await =>
            {
                tracing::info!("refusing a room message from a device its account doesn't list");
                (Decoded::Failed { retry: true }, false)
            }
            Some(sender) => omemo::decrypt(inner, sender, message, &addressing, known, repair).await,
            // The room hasn't said whose message it is yet.
            None => (Decoded::Failed { retry: true }, false),
        };
        if enveloped {
            body.protected = Some(Vec::new());
        }
        let failed = |retrying| MessageEncryption { sender_device: None, sender_trust: None, failed: true, retrying };
        match decoded {
            Decoded::Text { text, encryption, content } => {
                message.bodies = text.map(|text| BTreeMap::from([(Lang::new(), text)])).unwrap_or_default();
                body.encryption = Some(encryption);
                if let Some(content) = content {
                    body.protected = Some(content);
                }
            }
            Decoded::KeyTransport => return BodyOutcome::Nothing,
            Decoded::Duplicate | Decoded::FromThisDevice => {
                body.merge_only = true;
                message.bodies.clear();
            }
            // Retractions and reactions go to devices without OMEMO 2 beside the encryption,
            // which is only for OMEMO 2 devices: read them as the stanza says, like plaintext.
            Decoded::NotForThisDevice
                if has_payload(&message.payloads, "retract", NS_RETRACT)
                    || has_payload(&message.payloads, "reactions", ns::REACTIONS) =>
            {
                body.encrypted = false;
                message.bodies.clear();
            }
            Decoded::NotForThisDevice => {
                message.bodies.clear();
                body.encryption = Some(failed(false));
            }
            Decoded::Failed { retry } => {
                message.bodies.clear();
                body.encryption = Some(failed(retry));
            }
        }
    }
    let Some((_, raw)) = message.get_best_body_cloned(vec![]) else { return BodyOutcome::Body(body) };
    if raw.len() > crate::limits::MAX_BODY_BYTES {
        return BodyOutcome::Refused;
    }
    let ranges: Vec<(usize, usize)> = body
        .elements(&message.payloads)
        .iter()
        .filter(|p| p.is("fallback", NS_FALLBACK))
        .filter_map(|p| Fallback::try_from(p.clone()).ok())
        .filter(|f| f.for_.as_deref() == Some(NS_REPLY))
        .flat_map(|f| f.bodies.into_iter().filter_map(|b| Some((b.start?, b.end?))))
        .collect();
    let text = if ranges.is_empty() { raw } else { strip_fallback(&raw, &ranges) };
    body.text = clean_body(&text);
    BodyOutcome::Body(body)
}

fn wire_chat_state(state: &WireChatState) -> ChatState {
    match state {
        WireChatState::Active => ChatState::Active,
        WireChatState::Composing => ChatState::Composing,
        WireChatState::Paused => ChatState::Paused,
        WireChatState::Inactive => ChatState::Inactive,
        WireChatState::Gone => ChatState::Gone,
    }
}

/// A message of mine the server or a room sent back. One refused for coming too fast is sent
/// again after a pause, a few times, before it shows as failed.
async fn refused(inner: &Arc<Inner>, id: &str, error: Option<XmppError>) {
    let id = id.to_owned();
    let result = inner
        .store
        .call(move |c| {
            let Some((message, conversation)) = store::own_message_by_wire_id(c, &id)? else { return Ok(None) };
            store::set_send_state(c, message, SendState::Failed)?;
            Ok(Some((message, conversation)))
        })
        .await;
    let Ok(Some((message, conversation))) = result else { return };
    if error == Some(XmppError::RateLimited) && retry_rate_limited(inner, message) {
        return;
    }
    let mut effects = Effects::default();
    effects.update(&conversation, message);
    emit_effects(inner, effects).await;
}

/// Automatic sends of one message after a room says to slow down.
const MAX_RATE_LIMIT_RETRIES: u32 = 5;
/// A refusal this long after the last one starts the count again.
const RATE_LIMIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

/// Sends `row` again with the same ids after a growing pause (the refused copy never reached
/// anyone, so nothing is shown twice). False when it has been tried enough.
fn retry_rate_limited(inner: &Arc<Inner>, row: MessageId) -> bool {
    let now = std::time::Instant::now();
    let attempt = {
        let mut rt = inner.rt();
        rt.rate_limited.retain(|_, (_, at)| now.duration_since(*at) < RATE_LIMIT_WINDOW);
        let entry = rt.rate_limited.entry(row.0).or_insert((0, now));
        *entry = (entry.0 + 1, now);
        entry.0
    };
    if attempt > MAX_RATE_LIMIT_RETRIES {
        inner.rt().rate_limited.remove(&row.0);
        return false;
    }
    // Spread out, so messages refused together don't all come back at once.
    let spread = u64::try_from(row.0.rem_euclid(8)).unwrap_or(0) * 150;
    let delay = std::time::Duration::from_millis(500 * (1 << (attempt - 1)) + spread);
    let account = XmppAccount { inner: inner.clone() };
    inner.spawner().spawn(async move {
        tokio::time::sleep(delay).await;
        if let Err(error) = account.retry_message(row).await {
            tracing::info!(%error, "couldn't send a message again after slowing down");
        }
    });
    true
}

/// Remembers who is behind occupant ids in rooms with real addresses, for archived messages.
pub(crate) async fn remember_occupant(inner: &Inner, room: &BareJid, occupant_id: &str, jid: &BareJid) {
    let (room, oid, jid) = (room.to_string(), occupant_id.to_owned(), jid.to_string());
    if let Err(error) = inner.store.call(move |c| store::set_occupant_jid(c, &room, &oid, &jid)).await {
        tracing::debug!(%error, "couldn't remember an occupant");
    }
}

/// Applies one message to the database.
pub(crate) async fn process(
    inner: &Arc<Inner>,
    mut message: Message,
    delay_ms: Option<i64>,
    origin: Origin,
    effects: &mut Effects,
) {
    if message.type_ == MessageType::Error {
        if origin == Origin::Live
            && let Some(id) = &message.id
        {
            let error = payload::<xmpp_parsers::stanza_error::StanzaError>(&message.payloads, "error", ns::DEFAULT_NS)
                .map(|e| XmppError::from_stanza_error(&e));
            refused(inner, &id.0, error).await;
        }
        return;
    }
    let Some(cx) = resolve(inner, &message, &origin).await else { return };
    if cx.kind == ConversationKind::Chat && !cx.author.outgoing {
        let jid = cx.conversation.to_string();
        let domain = cx.conversation.domain().to_string();
        if inner.store.call(move |c| store::is_blocked(c, &jid, &domain)).await.unwrap_or(false) {
            return;
        }
    }
    let now = now_ms();
    let delay = delay_ms
        .or_else(|| payload::<Delay>(&message.payloads, "delay", ns::DELAY).map(|d| d.stamp.0.timestamp_millis()));
    let timestamp_ms = sane_timestamp(delay, now);
    let stanza_id = match &origin {
        Origin::Archive { id, .. } => clean_id(id),
        _ => {
            let by: BareJid = match cx.kind {
                ConversationKind::Chat | ConversationKind::Private => inner.me().clone(),
                ConversationKind::Group => cx.conversation.to_bare(),
            };
            message
                .payloads
                .iter()
                .filter(|p| p.is("stanza-id", ns::SID))
                .filter_map(|p| StanzaId::try_from(p.clone()).ok())
                .find(|s| s.by.to_bare() == by && s.by.resource().is_none())
                .and_then(|s| clean_id(&s.id))
        }
    };
    let ids = NewMessage {
        outgoing: cx.author.outgoing,
        sender_jid: cx.author.jid.clone().filter(|_| cx.kind != ConversationKind::Group || cx.author.outgoing),
        sender_nick: cx.author.nick.clone(),
        message_id: message.id.as_ref().and_then(|id| clean_id(&id.0)),
        origin_id: payload::<OriginId>(&message.payloads, "origin-id", ns::SID).and_then(|o| clean_id(&o.id)),
        stanza_id,
        ..NewMessage::default()
    };
    let encrypted = omemo::is_encrypted(&message);
    // The archive brings again what came live since the last catch-up: decrypting it twice
    // would fail (its keys are used), and look like a broken session.
    let known = encrypted && {
        let (key, probe) = (cx.conversation.to_string(), ids.clone());
        inner.store.call(move |c| store::stored_readable(c, &key, &probe)).await.unwrap_or(false)
    };
    let stanza = encrypted.then(|| to_xml(&Element::from(message.clone())));
    let read = match read_body(inner, &mut message, &cx, known, true).await {
        BodyOutcome::Body(read) => read,
        BodyOutcome::Nothing => return,
        BodyOutcome::Refused => {
            tracing::warn!("dropping a message with an oversized body");
            return;
        }
    };
    let failed = read.failed();
    if failed
        && origin == Origin::Live
        && cx.kind == ConversationKind::Chat
        && !cx.author.outgoing
        && read.encryption.is_some_and(|e| !e.retrying)
        && shares_presence(inner, &cx.conversation).await
    {
        // Strangers learn nothing of this device: an introduction would tell them it's online.
        omemo::introduce(inner, &cx.conversation.to_bare());
    }
    let body = read.text.clone();
    let elements = read.elements(&message.payloads);
    let conversation = cx.conversation.to_string();
    let kind = cx.kind;

    if apply_change(inner, &message, &read, &cx, effects).await {
        if !failed && !read.merge_only {
            // A copy that didn't decrypt before (live, or a page ago) stood in for it.
            let (key, probe) = (conversation.clone(), ids.clone());
            if let Ok(Some(id)) = inner.store.call(move |c| store::remove_placeholder_of(c, &key, &probe)).await {
                effects.remove(&conversation, id);
            }
        }
        return;
    }

    if kind != ConversationKind::Group
        && !cx.author.outgoing
        && let Some(receipt) = payload::<ReceiptReceived>(&message.payloads, "received", ns::RECEIPTS)
        && let Some(id) = clean_id(&receipt.id)
    {
        let key = conversation.clone();
        let changed = inner
            .store
            .call(move |c| match store::conversation_id(c, &key)? {
                Some(conv) => store::mark_delivered(c, conv, &id),
                None => Ok(None),
            })
            .await;
        if let Ok(Some(id)) = changed {
            effects.update(&conversation, id);
        }
    }

    if let Some(displayed) = payload::<Displayed>(&message.payloads, "displayed", ns::DISPLAYED_MARKERS)
        && let Some(id) = clean_id(&displayed.id.0)
    {
        let key = conversation.clone();
        let mine = cx.author.outgoing;
        let changed = inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok((false, Vec::new())) };
                if mine {
                    Ok((store::mark_read_up_to_ref(c, conv, kind, &id)?, Vec::new()))
                } else {
                    // In rooms: someone read it. Bounded, so an old marker can't touch everything.
                    Ok((false, store::mark_displayed_up_to(c, conv, kind, &id)?))
                }
            })
            .await;
        if let Ok((read_changed, displayed)) = changed {
            effects.conversations |= read_changed;
            for id in displayed {
                effects.update(&conversation, id);
            }
        }
    }

    if origin == Origin::Live
        && !cx.author.outgoing
        && let Some(state) = message
            .payloads
            .iter()
            .find(|p| p.has_ns(ns::CHATSTATES))
            .and_then(|p| WireChatState::try_from(p.clone()).ok())
    {
        let from = cx.author.nick.clone().or_else(|| cx.author.jid.clone()).unwrap_or_default();
        inner.emit(XmppEvent::Typing { conversation: cx.conversation.clone(), from, state: wire_chat_state(&state) });
    }

    if kind == ConversationKind::Group && body.is_none() && !message.subjects.is_empty() && !read.encrypted {
        let subject = message.get_best_subject_cloned(vec![]).and_then(|(_, s)| clean_line(&s, MAX_SUBJECT_CHARS));
        let key = conversation.clone();
        if inner
            .store
            .call(move |c| store::set_conversation_fields(c, &key, None, Some(subject.as_deref()), None, None))
            .await
            .is_ok()
        {
            effects.conversations = true;
        }
        return;
    }

    let tombstone = payload::<Retracted>(&message.payloads, "retracted", NS_RETRACT);
    let loopback = inner.allow_loopback_http();
    let attachment = if read.encrypted {
        // Only what was encrypted counts: elements beside the ciphertext could come from anyone.
        crate::files::attachment_of(&Message::new(None), body.as_deref(), loopback)
    } else {
        crate::files::attachment_of(&message, body.as_deref(), loopback)
    };
    // Clients send the file's URL as the body too, for those without OOB.
    let body = match (&attachment, body) {
        (Some(a), Some(b)) if b.trim() == a.url => None,
        (_, body) => body,
    };
    if body.is_none() && attachment.is_none() && tombstone.is_none() && !failed && !read.merge_only {
        return;
    }
    let reply = payload::<Reply>(elements, "reply", NS_REPLY)
        .and_then(|r| Some((clean_id(&r.id)?, r.to.map(|t| t.to_string()))));
    let retry = stanza.filter(|_| read.encryption.is_some_and(|e| e.failed && e.retrying));
    let new = NewMessage {
        occupant_id: cx.author.occupant_id.clone(),
        body,
        attachment,
        timestamp_ms,
        reply,
        send_state: None,
        encrypted: read.encrypted,
        encryption: read.encryption,
        merge_only: read.merge_only,
        markable: has_payload(&message.payloads, "markable", ns::DISPLAYED_MARKERS),
        retracted: tombstone.map(|t| crate::models::Retraction { by_moderator: t.moderated.is_some(), reason: None }),
        retry,
        retry_archived: matches!(origin, Origin::Archive { .. }),
        ..ids
    };
    let key = conversation.clone();
    let name = (kind == ConversationKind::Private).then(|| cx.conversation.resource().map(|r| r.to_string())).flatten();
    let stored = inner
        .store
        .transaction(move |c| {
            let conv = store::ensure_conversation(c, &key, kind)?;
            if let Some(name) = &name {
                store::set_conversation_fields(c, &key, Some(Some(name)), None, None, None)?;
            }
            store::insert_message(c, conv, &new)
        })
        .await;
    match stored {
        Ok(Stored::New(id)) => {
            effects.add(&conversation, id);
            let wants_receipt = has_payload(&message.payloads, "request", ns::RECEIPTS);
            if wants_receipt
                && origin == Origin::Live
                && kind == ConversationKind::Chat
                && !cx.author.outgoing
                && inner.sends_receipts()
            {
                send_receipt(inner, &cx, &message).await;
            }
        }
        Ok(Stored::Merged(id)) => effects.update(&conversation, id),
        Ok(Stored::Duplicate(_) | Stored::Skipped | Stored::Hidden(_)) => {}
        Err(error) => tracing::warn!(%error, "couldn't store a message"),
    }
}

/// Applies what a message changes about another (a correction, retraction or reaction) to
/// that message. `false` when it changes none.
async fn apply_change(inner: &Arc<Inner>, message: &Message, read: &Body, cx: &Context, effects: &mut Effects) -> bool {
    let elements = read.elements(&message.payloads);
    let conversation = cx.conversation.to_string();
    let kind = cx.kind;
    if let Some(replace) = payload::<Replace>(elements, "replace", ns::MESSAGE_CORRECT) {
        // A correction we can't read (again) changes nothing.
        if read.merge_only || read.failed() {
            return true;
        }
        let (Some(body), Some(original)) = (read.text.clone(), clean_id(&replace.id.0)) else { return true };
        let author = cx.author.clone();
        let key = conversation.clone();
        let encrypted = read.encrypted;
        let changed = inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok(None) };
                store::apply_correction(c, conv, kind, &original, &author, &body, encrypted)
            })
            .await;
        if let Ok(Some(id)) = changed {
            effects.update(&conversation, id);
            effects.conversations = true;
        }
        return true;
    }

    if let Some(retract) = payload::<Retract>(elements, "retract", NS_RETRACT) {
        let Some(target) = clean_id(&retract.id) else { return true };
        let from_room = message.from.as_ref().is_some_and(|f| f.resource().is_none());
        let moderated = retract.moderated.is_some();
        if moderated && !(kind == ConversationKind::Group && from_room) {
            return true;
        }
        let reason = retract.reason.as_deref().and_then(|r| clean_line(r, MAX_SUBJECT_CHARS));
        let author = cx.author.clone();
        let key = conversation.clone();
        let changed = inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok(None) };
                if moderated {
                    store::apply_moderation(c, conv, &target, reason.as_deref())
                } else {
                    store::apply_retraction(c, conv, kind, &target, &author)
                }
            })
            .await;
        if let Ok(Some(id)) = changed {
            effects.update(&conversation, id);
            effects.conversations = true;
        }
        return true;
    }

    if let Some(reactions) = payload::<Reactions>(elements, "reactions", ns::REACTIONS) {
        let Some(target) = clean_id(&reactions.id) else { return true };
        let mut emojis: Vec<String> = reactions.reactions.iter().filter_map(|r| clean_reaction(&r.emoji)).collect();
        emojis.sort();
        emojis.dedup();
        emojis.truncate(MAX_REACTIONS_PER_SENDER);
        let own = cx.author.outgoing;
        let sender = reaction_key(inner, cx);
        let Some(sender) = sender else { return true };
        let key = conversation.clone();
        let changed = inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok(None) };
                store::set_reactions(c, conv, kind, &target, &sender, own, &emojis)
            })
            .await;
        if let Ok(Some(id)) = changed {
            effects.update(&conversation, id);
        }
        return true;
    }
    false
}

/// Who a reaction is from, as stored: the address in one-to-one chats, the occupant id (or
/// nickname) in rooms.
fn reaction_key(inner: &Inner, cx: &Context) -> Option<String> {
    match cx.kind {
        ConversationKind::Chat | ConversationKind::Private if cx.author.outgoing => Some(inner.me().to_string()),
        ConversationKind::Chat | ConversationKind::Private => cx.author.jid.clone(),
        ConversationKind::Group => cx.author.occupant_id.clone().or_else(|| cx.author.nick.clone()),
    }
}

/// Whether `jid` may see our presence: only they learn when this device is online.
async fn shares_presence(inner: &Inner, jid: &Jid) -> bool {
    let key = jid.to_bare().to_string();
    let subscription = inner.store.call(move |c| store::roster_subscription(c, &key)).await.ok().flatten();
    subscription.is_some_and(crate::models::Subscription::shares_ours)
}

/// Delivery receipts only go to people who may see our presence anyway: a receipt says we're
/// online (XEP-0184 §8).
async fn send_receipt(inner: &Inner, cx: &Context, message: &Message) {
    let Some(id) = message.id.as_ref().and_then(|id| clean_id(&id.0)) else { return };
    if !shares_presence(inner, &cx.conversation).await {
        return;
    }
    let to = message.from.clone().unwrap_or_else(|| cx.peer.clone());
    let receipt = Message::new(Some(to)).with_payload(ReceiptReceived { id });
    let mut receipt = receipt;
    receipt.type_ = MessageType::Chat;
    receipt.id = Some(Id(new_id()));
    inner.link.send_now(receipt);
}

/// Sends a stanza that must reach the server, keeping it in the outbox until it does and
/// following its acknowledgement.
pub(crate) async fn send_reliably(inner: &Arc<Inner>, message: Message, row: Option<MessageId>) -> Result<()> {
    let xml = to_xml(&Element::from(message.clone()));
    let created = now_ms();
    let outbox_id = inner.store.call(move |c| store::outbox_add(c, row.map(|r| r.0), &xml, created)).await?;
    dispatch(inner.clone(), outbox_id, row, message);
    Ok(())
}

/// Hands one outbox entry to the stream and follows it until the server confirms it. A stream
/// that breaks first leaves it in the outbox for the next session.
fn dispatch(inner: Arc<Inner>, outbox_id: i64, row: Option<MessageId>, message: Message) {
    if !inner.rt().in_flight.insert(outbox_id) {
        return;
    }
    inner.spawner().spawn(async move {
        let mut attempts = 0;
        let final_state = loop {
            let token = match inner.link.send(message.clone()).await {
                Ok(token) => token,
                // Not connected: the outbox keeps it for the next connection.
                Err(_) => break None,
            };
            let sm = inner.rt().sm_enabled;
            match settled(token).await {
                Some(StanzaStage::Acked) => break Some(SendState::Acked),
                Some(StanzaStage::Sent) if !sm => break Some(SendState::Sent),
                Some(StanzaStage::Failed) => break Some(SendState::Failed),
                // Written to a stream that broke before the server acknowledged it.
                _ => {
                    attempts += 1;
                    if attempts >= 5 {
                        break None;
                    }
                }
            }
        };
        inner.rt().in_flight.remove(&outbox_id);
        let Some(state) = final_state else { return };
        settle(&inner, outbox_id, row, state).await;
    });
}

/// Records how an outbox entry ended and drops it from the outbox.
async fn settle(inner: &Inner, outbox_id: i64, row: Option<MessageId>, state: SendState) {
    let changed = inner
        .store
        .call(move |c| {
            store::outbox_remove(c, outbox_id)?;
            let Some(row) = row else { return Ok(None) };
            store::set_send_state(c, row, state)?;
            store::conversation_jid_of(c, row)
        })
        .await;
    if let (Ok(Some(conversation)), Some(row)) = (changed, row) {
        let mut effects = Effects::default();
        effects.update(&conversation, row);
        emit_effects(inner, effects).await;
    }
}

/// Sends whatever the outbox still holds (after every new session, or a restart). Entries older
/// than the expiry are given up on: their messages show as failed, for the person to retry.
pub(crate) async fn flush_outbox(inner: &Arc<Inner>) {
    let Ok(entries) = inner.store.call(store::outbox).await else { return };
    let expiry = i64::try_from(inner.config.timeouts.outbox_expiry.as_millis()).unwrap_or(i64::MAX);
    let now = now_ms();
    for entry in entries {
        if inner.rt().in_flight.contains(&entry.id) {
            continue;
        }
        let row = entry.message_row.map(MessageId);
        if now.saturating_sub(entry.created_ms) > expiry {
            tracing::info!("giving up on a message the server never confirmed");
            settle(inner, entry.id, row, SendState::Failed).await;
            continue;
        }
        let Some(message) = from_xml(&entry.stanza).and_then(|el| Message::try_from(el).ok()) else {
            let _ = inner.store.call(move |c| store::outbox_remove(c, entry.id)).await;
            continue;
        };
        dispatch(inner.clone(), entry.id, row, message);
    }
}

/// Options for [`XmppAccount::send_message`]. Whether the message is encrypted follows the
/// conversation (see [`XmppAccount::encryption_state`]), never a per-message choice.
#[derive(Debug, Clone, Default)]
pub struct SendOptions {
    /// Answer this message (XEP-0461).
    pub reply_to: Option<MessageId>,
    /// A file already uploaded, sent with XEP-0066 and XEP-0447 (an https URL) or inside the
    /// encrypted message (an `aesgcm://` URL from `upload_file` in an encrypted conversation).
    pub attachment: Option<Attachment>,
}

const RETRACT_FALLBACK: &str =
    "This person attempted to retract a previous message, but it's unsupported by your client.";
const ENCRYPTED_FALLBACK: &str = "I sent you an OMEMO encrypted message but your client doesn't seem to support that.";

/// A message to compose: the same for a first send and a retry, which reuses the ids.
struct Draft {
    to: Jid,
    kind: ConversationKind,
    id: String,
    text: Option<String>,
    attachment: Option<Attachment>,
    /// The answered message's reference, its author, and the lines to quote.
    reply: Option<(String, Option<Jid>, Option<String>)>,
    /// A correction of the message with this id (XEP-0308).
    replaces: Option<String>,
}

/// Builds the stanza for a draft, encrypting it when the conversation is encrypted. Returns
/// whether it was. Fails, without anything sent, when encryption is on and impossible.
async fn compose(inner: &Arc<Inner>, draft: &Draft) -> Result<(Message, bool)> {
    let mut message = Message::new(Some(draft.to.clone()));
    message.type_ = match draft.kind {
        ConversationKind::Group => MessageType::Groupchat,
        ConversationKind::Chat | ConversationKind::Private => MessageType::Chat,
    };
    message.id = Some(Id(draft.id.clone()));
    message.payloads.push(OriginId { id: draft.id.clone() }.into());
    if draft.kind == ConversationKind::Private {
        // Marks a private message through a room, so our server doesn't copy it to our other
        // devices, which aren't in the room (XEP-0280 §6).
        message.payloads.push(MucUser::new().into());
    }
    // What changes what the message says: inside the encryption for OMEMO 2, beside it for
    // OMEMO 0.3 and in the clear.
    let mut protected: Vec<Element> = Vec::new();
    if let Some(original) = &draft.replaces {
        protected.push(Replace { id: Id(original.clone()) }.into());
    } else {
        message.payloads.push(Markable.into());
        if draft.kind == ConversationKind::Chat {
            message.payloads.push(ReceiptRequest.into());
            message.payloads.push(WireChatState::Active.into());
        }
    }

    let mut wire_body = draft.text.clone().unwrap_or_default();
    if let Some((ref_id, reply_to, quoted)) = &draft.reply {
        let quote: String =
            quoted.as_deref().unwrap_or_default().lines().take(3).map(|line| format!("> {line}\n")).collect();
        if !quote.is_empty() {
            let len = quote.chars().count();
            wire_body = format!("{quote}{wire_body}");
            protected.push(
                Fallback {
                    for_: Some(NS_REPLY.to_owned()),
                    bodies: vec![FallbackRange { start: Some(0), end: Some(len) }],
                }
                .into(),
            );
        }
        protected.push(Reply { to: reply_to.clone(), id: ref_id.clone() }.into());
    }

    let recipients = omemo::recipients(inner, &draft.to, draft.kind).await?;
    let loopback = inner.allow_loopback_http();
    if let Some(attachment) = &draft.attachment {
        if crate::aesgcm::parse_link(&attachment.url, loopback).is_some() {
            if recipients.is_none() {
                return Err(XmppError::invalid("an encrypted file goes to an encrypted conversation"));
            }
            if !wire_body.is_empty() {
                return Err(XmppError::invalid("an encrypted file goes in a message of its own"));
            }
            wire_body = attachment.url.clone();
        } else {
            let url = checked_url(&attachment.url, loopback)
                .ok_or_else(|| XmppError::invalid("attachments need an https URL"))?;
            if recipients.is_none() {
                message.payloads.push(Oob { url: url.to_string(), desc: attachment.description.clone() }.into());
                message.payloads.push(crate::files::sfs_element(attachment));
            }
            if wire_body.is_empty() {
                wire_body = url.to_string();
            }
        }
    }
    let encrypted = match recipients {
        Some(recipients) => {
            let to = draft.to.to_bare();
            let sealed = omemo::encrypt(inner, &recipients, Some(&wire_body), &protected, &to, omemo::Reach::Everyone)
                .await?
                .ok_or(XmppError::Encryption(crate::models::EncryptionError::NoDevices { jid: to }))?;
            message.payloads.extend(sealed.elements);
            message.payloads.push(omemo::eme_hint(sealed.version));
            if sealed.legacy {
                message.payloads.extend(protected);
            }
            wire_body = ENCRYPTED_FALLBACK.to_owned();
            true
        }
        None => {
            message.payloads.extend(protected);
            false
        }
    };
    message.bodies.insert(Lang::new(), wire_body);
    message.payloads.push(StoreHint.into());
    Ok((message, encrypted))
}

fn own_encryption(encrypted: bool) -> Option<MessageEncryption> {
    encrypted.then_some(MessageEncryption { sender_device: None, sender_trust: None, failed: false, retrying: false })
}

impl XmppAccount {
    /// The conversation an address means, and its kind: a room occupant's address is a private
    /// conversation; any other full address is the contact's one-to-one chat.
    pub(crate) async fn resolve_conversation(&self, jid: &Jid) -> Result<(Jid, ConversationKind)> {
        let bare = jid.to_bare();
        if is_room(&self.inner, &bare).await {
            return Ok(match jid.resource() {
                Some(_) => (jid.clone(), ConversationKind::Private),
                None => (Jid::from(bare), ConversationKind::Group),
            });
        }
        Ok((Jid::from(bare), ConversationKind::Chat))
    }

    fn my_room_nick(&self, room: &BareJid) -> Option<String> {
        self.inner.rt().rooms.get(room).map(|r| r.nick.clone())
    }

    /// Conversations, newest activity first.
    pub async fn conversations(&self, offset: usize, limit: usize) -> Result<Vec<Conversation>> {
        self.inner.store.call(move |c| store::conversations(c, offset, limit)).await
    }

    pub async fn conversation(&self, jid: &(impl ConversationJid + ?Sized)) -> Result<Option<Conversation>> {
        let key = jid.conversation_jid().to_string();
        self.inner.store.call(move |c| store::conversation(c, &key)).await
    }

    /// Opens (or creates) a one-to-one conversation.
    pub async fn open_chat(&self, jid: &BareJid) -> Result<Conversation> {
        let key = jid.to_string();
        let conversation = self
            .inner
            .store
            .call(move |c| {
                store::ensure_conversation(c, &key, ConversationKind::Chat)?;
                store::conversation(c, &key)
            })
            .await?
            .ok_or(XmppError::NotFound)?;
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(conversation)
    }

    /// Up to `limit` messages before `before` (or the newest), oldest first.
    pub async fn messages(
        &self,
        conversation: &(impl ConversationJid + ?Sized),
        before: Option<MessageId>,
        limit: usize,
    ) -> Result<MessagePage> {
        let key = conversation.conversation_jid().to_string();
        self.inner.store.call(move |c| store::messages_page(c, &key, before, limit)).await
    }

    pub async fn message(&self, id: MessageId) -> Result<Option<Record>> {
        self.inner.store.call(move |c| store::message(c, id)).await
    }

    /// A conversation's message by its id in the archive (its stanza-id), if it's stored here.
    pub async fn message_by_archive_id(
        &self,
        conversation: &(impl ConversationJid + ?Sized),
        archive_id: &str,
    ) -> Result<Option<Record>> {
        let (key, id) = (conversation.conversation_jid().to_string(), archive_id.to_owned());
        self.inner.store.call(move |c| store::message_by_stanza_id(c, &key, &id)).await
    }

    pub async fn set_archived(&self, conversation: &(impl ConversationJid + ?Sized), archived: bool) -> Result<()> {
        let key = conversation.conversation_jid().to_string();
        if !self.inner.store.call(move |c| store::set_archived(c, &key, archived)).await? {
            return Err(XmppError::NotFound);
        }
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(())
    }

    /// The reference, author and text of a message being answered.
    async fn reply_target(
        &self,
        target: MessageId,
        kind: ConversationKind,
    ) -> Result<(String, Option<Jid>, Option<String>)> {
        let original = self.message(target).await?.ok_or(XmppError::NotFound)?;
        let ref_id = match kind {
            ConversationKind::Chat | ConversationKind::Private => {
                original.message_id.clone().or(original.origin_id.clone())
            }
            ConversationKind::Group => original.stanza_id.clone(),
        }
        .ok_or(XmppError::NotFound)?;
        let reply_to: Option<Jid> = match kind {
            ConversationKind::Chat => original.sender.jid.clone().map(Jid::from),
            ConversationKind::Private => (!original.is_outgoing).then(|| original.conversation.clone()),
            ConversationKind::Group => original
                .sender
                .nick
                .as_deref()
                .and_then(|nick| jid::ResourcePart::new(nick).ok())
                .map(|nick| Jid::from(original.conversation.to_bare().with_resource(&nick))),
        };
        Ok((ref_id, reply_to, original.body))
    }

    /// Sends a message; it's stored right away (as pending) and goes out as soon as there's a
    /// connection. `to` is a contact, a room, or a room occupant for a private message. In an
    /// encrypted conversation the message is encrypted; when that can't be done the send fails
    /// with [`XmppError::Encryption`] and nothing is stored or sent. Returns the stored message.
    pub async fn send_message(
        &self,
        to: &(impl ConversationJid + ?Sized),
        body: &str,
        options: SendOptions,
    ) -> Result<Record> {
        let text = clean_body(body);
        if body.len() > crate::limits::MAX_BODY_BYTES {
            return Err(XmppError::TooLarge { max_bytes: Some(crate::limits::MAX_BODY_BYTES as u64) });
        }
        if text.is_none() && options.attachment.is_none() {
            return Err(XmppError::invalid("empty message"));
        }
        let (to, kind) = self.resolve_conversation(&to.conversation_jid()).await?;
        let reply = match options.reply_to {
            Some(target) => Some(self.reply_target(target, kind).await?),
            None => None,
        };
        let id = new_id();
        let draft = Draft {
            to: to.clone(),
            kind,
            id: id.clone(),
            text: text.clone(),
            attachment: options.attachment.clone(),
            reply: reply.clone(),
            replaces: None,
        };
        let (message, encrypted) = compose(&self.inner, &draft).await?;

        let me = self.jid().to_string();
        let new = NewMessage {
            outgoing: true,
            sender_jid: Some(me),
            sender_nick: if kind == ConversationKind::Group { self.my_room_nick(&to.to_bare()) } else { None },
            occupant_id: None,
            message_id: Some(id.clone()),
            origin_id: Some(id),
            stanza_id: None,
            body: text,
            attachment: options.attachment.clone(),
            timestamp_ms: now_ms(),
            reply: reply.map(|(id, to, _)| (id, to.map(|j| j.to_string()))),
            send_state: Some(SendState::Pending),
            encrypted,
            encryption: own_encryption(encrypted),
            markable: true,
            retracted: None,
            merge_only: false,
            retry: None,
            retry_archived: false,
        };
        let key = to.to_string();
        let name = (kind == ConversationKind::Private).then(|| to.resource().map(|r| r.to_string())).flatten();
        let stored = self
            .inner
            .store
            .transaction(move |c| {
                let conv = store::ensure_conversation(c, &key, kind)?;
                if let Some(name) = &name {
                    store::set_conversation_fields(c, &key, Some(Some(name)), None, None, None)?;
                }
                store::insert_message(c, conv, &new)
            })
            .await?;
        let row = stored.id().ok_or(XmppError::NotFound)?;
        send_reliably(&self.inner, message, Some(row)).await?;
        let record = self.message(row).await?.ok_or(XmppError::NotFound)?;
        self.inner.emit(XmppEvent::MessagesAdded { conversation: to, messages: vec![record.clone()] });
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(record)
    }

    /// Sends a failed message of mine again (same ids, so a copy that did arrive isn't shown
    /// twice). Encrypted conversations encrypt it afresh, for the devices there are now.
    pub async fn retry_message(&self, id: MessageId) -> Result<Record> {
        let original = self.message(id).await?.ok_or(XmppError::NotFound)?;
        if !original.is_outgoing || original.retraction.is_some() {
            return Err(XmppError::Forbidden { message: "only your own messages can be sent again".into() });
        }
        if original.send_state != Some(SendState::Failed) {
            return Ok(original);
        }
        let (to, kind) = self.resolve_conversation(&original.conversation).await?;
        let wire_id = original.origin_id.clone().or(original.message_id.clone()).unwrap_or_else(new_id);
        let reply = match &original.reply_to {
            Some(reply) => {
                let quoted = match reply.message {
                    Some(target) => self.message(target).await?.and_then(|m| m.body),
                    None => None,
                };
                let to = reply.to.as_deref().and_then(|t| Jid::new(t).ok());
                Some((reply.id.clone(), to, quoted))
            }
            None => None,
        };
        let draft = Draft {
            to,
            kind,
            id: wire_id,
            text: original.body.clone(),
            attachment: original.attachment.clone(),
            reply,
            replaces: None,
        };
        let (message, encrypted) = compose(&self.inner, &draft).await?;
        let row = original.id;
        self.inner
            .store
            .call(move |c| {
                store::outbox_remove_for_message(c, row.0)?;
                c.execute(
                    "UPDATE messages SET send_state = ?2, encrypted = ?3 WHERE id = ?1",
                    rusqlite::params![row.0, SendState::Pending.to_db(), encrypted],
                )?;
                Ok(())
            })
            .await?;
        send_reliably(&self.inner, message, Some(row)).await?;
        let record = self.message(row).await?.ok_or(XmppError::NotFound)?;
        self.inner.emit(XmppEvent::MessagesUpdated {
            conversation: record.conversation.clone(),
            messages: vec![record.clone()],
        });
        Ok(record)
    }

    async fn own_message(&self, id: MessageId) -> Result<(Record, ConversationKind)> {
        let message = self.message(id).await?.ok_or(XmppError::NotFound)?;
        let (_, kind) = self.resolve_conversation(&message.conversation).await?;
        Ok((message, kind))
    }

    fn base_message(&self, to: &Jid, kind: ConversationKind) -> Message {
        let id = new_id();
        let mut message = Message::new(Some(to.clone()));
        message.type_ = match kind {
            ConversationKind::Group => MessageType::Groupchat,
            ConversationKind::Chat | ConversationKind::Private => MessageType::Chat,
        };
        message.id = Some(Id(id.clone()));
        message.payloads.push(OriginId { id }.into());
        if kind == ConversationKind::Private {
            message.payloads.push(MucUser::new().into());
        }
        message
    }

    /// In an encrypted conversation, encrypts `protected` (with `body`, for clients that don't
    /// know them) for the OMEMO 2 devices into `message`. Returns whether they also have to go
    /// in the clear beside it, as before OMEMO 2: for devices with OMEMO 0.3 only (which can
    /// carry nothing but a body), or when the conversation isn't encrypted.
    async fn seal_for_omemo_2(
        &self,
        message: &mut Message,
        conversation: &Jid,
        kind: ConversationKind,
        body: Option<&str>,
        protected: &[Element],
    ) -> Result<bool> {
        let Some(recipients) = omemo::recipients(&self.inner, conversation, kind).await? else { return Ok(true) };
        let to = conversation.to_bare();
        let sealed = omemo::encrypt(&self.inner, &recipients, body, protected, &to, omemo::Reach::Omemo2Only).await?;
        let Some(sealed) = sealed else { return Ok(true) };
        message.payloads.extend(sealed.elements);
        message.payloads.push(omemo::eme_hint(sealed.version));
        if !sealed.legacy && body.is_some() {
            message.bodies.insert(Lang::new(), ENCRYPTED_FALLBACK.to_owned());
        }
        Ok(sealed.legacy)
    }

    /// The stanza [`XmppAccount::send_message`] (or, with `correcting`, a correction) would send,
    /// encrypted as the conversation is, without storing or sending it. For tests that play a
    /// server altering what passes through it.
    #[doc(hidden)]
    pub async fn compose_for_tests(&self, to: &BareJid, body: &str, correcting: Option<&str>) -> Result<Element> {
        let (to, kind) = self.resolve_conversation(&Jid::from(to.clone())).await?;
        let draft = Draft {
            to,
            kind,
            id: new_id(),
            text: clean_body(body),
            attachment: None,
            reply: None,
            replaces: correcting.map(str::to_owned),
        };
        Ok(compose(&self.inner, &draft).await?.0.into())
    }

    /// Replaces the text of one of my messages (XEP-0308), encrypted when the conversation is.
    pub async fn correct_message(&self, id: MessageId, body: &str) -> Result<Record> {
        let (original, kind) = self.own_message(id).await?;
        if !original.is_outgoing || original.retraction.is_some() {
            return Err(XmppError::Forbidden { message: "only your own messages can be corrected".into() });
        }
        let text = clean_body(body).ok_or_else(|| XmppError::invalid("empty message"))?;
        let target = original.message_id.clone().or(original.origin_id.clone()).ok_or(XmppError::NotFound)?;
        let draft = Draft {
            to: original.conversation.clone(),
            kind,
            id: new_id(),
            text: Some(text.clone()),
            attachment: None,
            reply: None,
            replaces: Some(target.clone()),
        };
        let (message, _) = compose(&self.inner, &draft).await?;
        let key = original.conversation.to_string();
        let me = Author { outgoing: true, jid: Some(self.jid().to_string()), ..Default::default() };
        self.inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok(None) };
                store::apply_correction(c, conv, kind, &target, &me, &text, true)
            })
            .await?;
        send_reliably(&self.inner, message, None).await?;
        let record = self.message(id).await?.ok_or(XmppError::NotFound)?;
        self.inner.emit(XmppEvent::MessagesUpdated {
            conversation: original.conversation.clone(),
            messages: vec![record.clone()],
        });
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(record)
    }

    /// Takes back one of my messages (XEP-0424).
    pub async fn retract_message(&self, id: MessageId) -> Result<()> {
        let (original, kind) = self.own_message(id).await?;
        if !original.is_outgoing {
            return Err(XmppError::Forbidden {
                message: "only your own messages can be retracted; moderators use moderate".into(),
            });
        }
        let target = match kind {
            ConversationKind::Chat | ConversationKind::Private => {
                original.message_id.clone().or(original.origin_id.clone())
            }
            ConversationKind::Group => original.stanza_id.clone(),
        }
        .ok_or(XmppError::NotFound)?;
        let mut message = self.base_message(&original.conversation, kind);
        let protected: Vec<Element> = vec![
            Retract { id: target.clone(), moderated: None, reason: None }.into(),
            Fallback { for_: Some(NS_RETRACT.to_owned()), bodies: Vec::new() }.into(),
        ];
        let in_clear = self
            .seal_for_omemo_2(&mut message, &original.conversation, kind, Some(RETRACT_FALLBACK), &protected)
            .await?;
        if in_clear {
            message.bodies.insert(Lang::new(), RETRACT_FALLBACK.to_owned());
            message.payloads.extend(protected);
        }
        message.payloads.push(StoreHint.into());
        let key = original.conversation.to_string();
        let me = Author { outgoing: true, jid: Some(self.jid().to_string()), ..Default::default() };
        self.inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok(None) };
                store::apply_retraction(c, conv, kind, &target, &me)
            })
            .await?;
        send_reliably(&self.inner, message, None).await?;
        let record = self.message(id).await?.ok_or(XmppError::NotFound)?;
        self.inner
            .emit(XmppEvent::MessagesUpdated { conversation: original.conversation.clone(), messages: vec![record] });
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(())
    }

    /// Sets my reactions to a message to exactly `emojis` (XEP-0444); empty removes them.
    pub async fn react(&self, id: MessageId, emojis: &[String]) -> Result<Record> {
        let (target, kind) = self.own_message(id).await?;
        let mut emojis: Vec<String> = emojis.iter().filter_map(|e| clean_reaction(e)).collect();
        emojis.sort();
        emojis.dedup();
        if emojis.len() > MAX_REACTIONS_PER_SENDER {
            return Err(XmppError::TooLarge { max_bytes: None });
        }
        let ref_id = match kind {
            ConversationKind::Chat | ConversationKind::Private => {
                target.message_id.clone().or(target.origin_id.clone())
            }
            ConversationKind::Group => target.stanza_id.clone(),
        }
        .ok_or(XmppError::NotFound)?;
        let mut message = self.base_message(&target.conversation, kind);
        let protected: Vec<Element> = vec![
            Reactions { id: ref_id.clone(), reactions: emojis.iter().map(|e| Reaction { emoji: e.clone() }).collect() }
                .into(),
        ];
        if self.seal_for_omemo_2(&mut message, &target.conversation, kind, None, &protected).await? {
            message.payloads.extend(protected);
        }
        message.payloads.push(StoreHint.into());
        let sender = match kind {
            ConversationKind::Chat | ConversationKind::Private => self.jid().to_string(),
            ConversationKind::Group => {
                let rt = self.inner.rt();
                let room = rt.rooms.get(&target.conversation.to_bare());
                room.and_then(|r| r.my_occupant_id.clone().or_else(|| Some(r.nick.clone())))
                    .ok_or(XmppError::NotConnected)?
            }
        };
        let key = target.conversation.to_string();
        self.inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok(None) };
                store::set_reactions(c, conv, kind, &ref_id, &sender, true, &emojis)
            })
            .await?;
        send_reliably(&self.inner, message, None).await?;
        let record = self.message(id).await?.ok_or(XmppError::NotFound)?;
        self.inner.emit(XmppEvent::MessagesUpdated {
            conversation: target.conversation.clone(),
            messages: vec![record.clone()],
        });
        Ok(record)
    }

    /// Whether read markers go to this conversation: always one-to-one; in rooms only private
    /// (members-only) ones small enough for them to mean something.
    fn markers_wanted(&self, conversation: &Jid, kind: ConversationKind) -> bool {
        match kind {
            ConversationKind::Chat | ConversationKind::Private => true,
            ConversationKind::Group => {
                let rt = self.inner.rt();
                rt.rooms
                    .get(&conversation.to_bare())
                    .is_some_and(|r| r.private && r.occupants.len() <= MAX_MARKER_ROOM_OCCUPANTS)
            }
        }
    }

    /// Marks a conversation read here and on my other devices (XEP-0490, whatever the receipts
    /// setting), and tells the sender with a chat marker (XEP-0333). In private rooms the marker
    /// goes to the room, so people see who read what; in bigger or public rooms it doesn't go.
    /// With receipts off (`set_send_receipts`) no marker goes out. Reading also clears a
    /// conversation's marked-unread.
    pub async fn mark_read(&self, conversation: &(impl ConversationJid + ?Sized)) -> Result<()> {
        let (conversation, kind) = self.resolve_conversation(&conversation.conversation_jid()).await?;
        let key = conversation.to_string();
        // The archive whose stanza-ids name the conversation's messages.
        let archive = match kind {
            ConversationKind::Chat => Some(self.jid().to_string()),
            ConversationKind::Group => Some(conversation.to_bare().to_string()),
            ConversationKind::Private => None,
        };
        let (latest, position) = self
            .inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok((None, None)) };
                let marker = store::latest_markable(c, conv, kind)?;
                if let Some(ts) = store::latest_timestamp(c, conv)? {
                    store::mark_read_up_to(c, conv, ts)?;
                }
                let position = match &archive {
                    Some(by) => store::read_here(c, conv, &key, by)?,
                    None => None,
                };
                Ok((marker, position))
            })
            .await?;
        self.inner.emit(XmppEvent::ConversationsChanged);
        if position.is_some() {
            crate::displayed::send_soon(&self.inner);
        }
        let key = conversation.to_string();
        if let Ok(Some(row)) = self.inner.store.call(move |c| store::mark(c, &key)).await
            && row.mark.marked_unread
        {
            let read = crate::models::ConversationMark { marked_unread: false, ..row.mark };
            if let Err(error) = self.set_conversation_mark(read).await {
                tracing::info!(%error, "couldn't clear a conversation's marked-unread");
            }
        }
        let Some((_, ref_id, _)) = latest else { return Ok(()) };
        if !self.inner.sends_receipts() || !self.markers_wanted(&conversation, kind) {
            return Ok(());
        }
        let mut message = self.base_message(&conversation, kind);
        message.payloads.push(Displayed { id: Id(ref_id) }.into());
        message.payloads.push(StoreHint.into());
        // Markers are best effort: losing one only delays the read state.
        if self.inner.link.state().is_connected() {
            self.inner.link.send_now(message);
        }
        Ok(())
    }

    /// Typing notifications (XEP-0085). Not stored, not retried.
    pub fn send_chat_state(&self, conversation: &(impl ConversationJid + ?Sized), state: ChatState) {
        let conversation = conversation.conversation_jid();
        let room = self.inner.rt().rooms.contains_key(&conversation.to_bare());
        let kind = match (room, conversation.resource()) {
            (true, None) => ConversationKind::Group,
            (true, Some(_)) => ConversationKind::Private,
            (false, _) => ConversationKind::Chat,
        };
        let to = if kind == ConversationKind::Chat { Jid::from(conversation.to_bare()) } else { conversation };
        let mut message = Message::new(Some(to));
        message.type_ = if kind == ConversationKind::Group { MessageType::Groupchat } else { MessageType::Chat };
        let wire = match state {
            ChatState::Active => WireChatState::Active,
            ChatState::Composing => WireChatState::Composing,
            ChatState::Paused => WireChatState::Paused,
            ChatState::Inactive => WireChatState::Inactive,
            ChatState::Gone => WireChatState::Gone,
        };
        message.payloads.push(wire.into());
        message.payloads.push(NoStoreHint.into());
        if kind == ConversationKind::Private {
            message.payloads.push(MucUser::new().into());
        }
        if self.inner.link.state().is_connected() {
            self.inner.link.send_now(message);
        }
    }
}

/// How often a message that failed to decrypt is tried again before it counts as unreadable.
const MAX_DECRYPTION_ATTEMPTS: i64 = 3;
/// The most messages one retry tries.
const DECRYPTION_RETRY_BATCH: usize = 200;
/// How long a retry waits for more reasons to run: a catch-up brings many new sessions at once.
const DECRYPTION_RETRY_GATHER: std::time::Duration = std::time::Duration::from_secs(1);

/// Tries the messages that failed to decrypt but may still, soon: once for any number of calls
/// in the meantime.
pub(crate) fn retry_decryptions_soon(inner: &Arc<Inner>) {
    {
        let mut rt = inner.rt();
        if rt.decryption_retry_due {
            return;
        }
        rt.decryption_retry_due = true;
    }
    let inner = inner.clone();
    inner.spawner().spawn(async move {
        tokio::time::sleep(DECRYPTION_RETRY_GATHER).await;
        inner.rt().decryption_retry_due = false;
        retry_decryptions(&inner).await;
    });
}

/// Decrypts again the messages that failed for a reason that can pass (a session that arrived
/// after them, a room member not known yet). Each is tried a few times, then shown as unreadable.
pub(crate) async fn retry_decryptions(inner: &Arc<Inner>) {
    let pending = match inner.store.call(|c| store::pending_decryptions(c, DECRYPTION_RETRY_BATCH)).await {
        Ok(pending) => pending,
        Err(error) => return tracing::debug!(%error, "couldn't read the messages to decrypt again"),
    };
    let mut effects = Effects::default();
    for row in pending {
        let (id, conversation) = (row.id, row.conversation.clone());
        let outcome = retry_one(inner, row, &mut effects).await;
        let stored = inner
            .store
            .call(move |c| match outcome {
                Retried::Message(decrypted) => store::complete_decryption(c, id, &decrypted).map(|()| Some(true)),
                Retried::Change => store::remove_placeholder(c, id).map(|()| None),
                Retried::Later => store::note_decryption_attempt(c, id, MAX_DECRYPTION_ATTEMPTS).map(Some),
                Retried::Never => store::give_up_decryption(c, id).map(|()| Some(true)),
            })
            .await;
        match stored {
            Ok(Some(true)) => effects.update(&conversation, id),
            Ok(Some(false)) => {}
            Ok(None) => effects.remove(&conversation, id),
            Err(error) => tracing::debug!(%error, "couldn't store a retried decryption"),
        }
    }
    emit_effects(inner, effects).await;
}

/// What trying a kept message again gave.
enum Retried {
    /// It reads now: what it says, to fill in its placeholder.
    Message(Box<NewMessage>),
    /// It was a correction, retraction or reaction, now applied: the placeholder goes.
    Change,
    /// Still not readable; worth another try.
    Later,
    /// It never will be readable here.
    Never,
}

/// The account behind a kept message, as when it arrived. Only a room's archive vouches for the
/// account a stanza names; live, anyone in the room could have written it.
async fn retry_sender(inner: &Inner, row: &store::PendingDecryption, message: &Message) -> Option<BareJid> {
    let room = Jid::new(&row.conversation).ok()?.to_bare();
    match row.kind {
        _ if row.author.outgoing => Some(inner.me().clone()),
        ConversationKind::Chat => Some(room),
        ConversationKind::Group => {
            let (nick, oid) = (row.author.nick.as_deref(), row.author.occupant_id.as_deref());
            room_sender_account(inner, &room, nick, oid, message, row.archived).await
        }
        ConversationKind::Private => None,
    }
}

/// One retry. What the message changes about others applies here, into `effects`.
async fn retry_one(inner: &Arc<Inner>, row: store::PendingDecryption, effects: &mut Effects) -> Retried {
    let Some(mut message) = from_xml(&row.stanza).and_then(|element| Message::try_from(element).ok()) else {
        return Retried::Never;
    };
    let Ok(conversation) = Jid::new(&row.conversation) else { return Retried::Never };
    if row.kind == ConversationKind::Private {
        return Retried::Never;
    }
    let sender_account = retry_sender(inner, &row, &message).await;
    let cx = Context { peer: conversation.clone(), conversation, kind: row.kind, author: row.author, sender_account };
    let BodyOutcome::Body(read) = read_body(inner, &mut message, &cx, false, false).await else {
        return Retried::Never;
    };
    match read.encryption {
        Some(e) if e.failed && e.retrying => return Retried::Later,
        Some(e) if e.failed => return Retried::Never,
        _ if read.merge_only => return Retried::Never,
        _ => {}
    }
    if apply_change(inner, &message, &read, &cx, effects).await {
        return Retried::Change;
    }
    let elements = read.elements(&message.payloads);
    let reply = payload::<Reply>(elements, "reply", NS_REPLY)
        .and_then(|r| Some((clean_id(&r.id)?, r.to.map(|t| t.to_string()))));
    let attachment =
        crate::files::attachment_of(&Message::new(None), read.text.as_deref(), inner.allow_loopback_http());
    let body = match (&attachment, read.text) {
        (Some(a), Some(b)) if b.trim() == a.url => None,
        (_, body) => body,
    };
    if body.is_none() && attachment.is_none() {
        return Retried::Never;
    }
    Retried::Message(Box::new(NewMessage {
        body,
        attachment,
        reply,
        encryption: read.encryption,
        encrypted: true,
        ..NewMessage::default()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AccountConfig, SecretStore};

    struct NoSecrets;

    impl SecretStore for NoSecrets {
        fn load(&self, _: &str) -> Option<String> {
            None
        }
        fn save(&self, _: &str, _: &str) -> bool {
            true
        }
        fn delete(&self, _: &str) {}
    }

    const ROOM: &str = "team@rooms.example.org";

    // A live room message that didn't decrypt was retried as if the room's archive vouched for
    // the account its stanza names, so whoever wrote it could pass as someone else.
    #[tokio::test]
    async fn a_live_room_message_kept_to_decrypt_again_names_no_account_of_its_own() {
        let dir = tempfile::tempdir().expect("dir");
        let me = BareJid::new("me@example.org").expect("jid");
        let account =
            crate::XmppAccount::open(AccountConfig::new(dir.path(), me, Arc::new(NoSecrets))).await.expect("opens");
        let inner = &account.inner;
        inner
            .store
            .call(|c| {
                store::ensure_conversation(c, ROOM, ConversationKind::Group)?;
                store::set_conversation_fields(c, ROOM, None, None, Some(Some("me")), None)
            })
            .await
            .expect("a room");
        let stanza = format!(
            "<message xmlns='jabber:client' from='{ROOM}/mallory' type='groupchat' id='m1'>\
               <encrypted xmlns='eu.siacs.conversations.axolotl'><header sid='7'><iv>AAAAAAAAAAAAAAAA</iv></header>\
                 <payload>AAAA</payload></encrypted>\
               <x xmlns='http://jabber.org/protocol/muc#user'><item jid='carol@example.org/phone' affiliation='member' role='participant'/></x>\
             </message>"
        );
        let message = Message::try_from(stanza.parse::<Element>().expect("xml")).expect("a message");
        let mut effects = Effects::default();
        process(inner, message.clone(), None, Origin::Live, &mut effects).await;

        let mut pending = inner.store.call(|c| store::pending_decryptions(c, 10)).await.expect("reads");
        assert_eq!(pending.len(), 1, "kept to try again");
        let row = pending.remove(0);
        assert_eq!(retry_sender(inner, &row, &message).await, None, "the stanza's own word isn't taken");
        let from_archive = store::PendingDecryption { archived: true, ..row };
        assert_eq!(
            retry_sender(inner, &from_archive, &message).await.map(|j| j.to_string()).as_deref(),
            Some("carol@example.org"),
            "the room's archive is"
        );
    }
}
