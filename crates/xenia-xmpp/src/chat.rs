//! Messages, both ways: carbons (XEP-0280), stanza-ids (0359), receipts (0184), markers (0333),
//! chat states (0085), corrections (0308), retractions (0424), moderation (0425), reactions
//! (0444), replies (0461 with 0428 fallbacks) and out-of-band files (0066).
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
        sanitize_file_name,
    },
    models::{
        Attachment, ChatState, Conversation, ConversationKind, Message as Record, MessageId, MessagePage, SendState,
        XmppEvent,
    },
    payloads::{
        Fallback, FallbackRange, NS_FALLBACK, NS_REPLY, NS_RETRACT, NoStoreHint, Reply, Retract, Retracted, StoreHint,
        strip_fallback,
    },
    store::{self, Author, NewMessage, Stored},
    util::{from_xml, has_payload, new_id, now_ms, payload, sane_timestamp, to_xml},
};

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
    pub conversations: bool,
}

impl Effects {
    fn add(&mut self, conversation: &str, id: MessageId) {
        self.added.entry(conversation.to_owned()).or_default().push(id);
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
        let Ok(jid) = BareJid::new(&conversation) else { continue };
        if let Ok(messages) = inner.store.call(move |c| store::messages_by_id(c, &ids)).await {
            inner.emit(XmppEvent::MessagesAdded { conversation: jid, messages });
        }
    }
    for (conversation, ids) in effects.updated {
        let Ok(jid) = BareJid::new(&conversation) else { continue };
        if let Ok(messages) = inner.store.call(move |c| store::messages_by_id(c, &ids)).await {
            inner.emit(XmppEvent::MessagesUpdated { conversation: jid, messages });
        }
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
    if crate::muc::handle_invite(inner, &mut message).await {
        return;
    }
    let mut effects = Effects::default();
    process(inner, message, None, Origin::Live, &mut effects).await;
    emit_effects(inner, effects).await;
}

/// Who a message is from and which conversation it belongs to.
struct Context {
    conversation: BareJid,
    kind: ConversationKind,
    author: Author,
    /// The other side's address (for receipts): bare in one-to-one, the room otherwise.
    peer: Jid,
}

fn is_own_archive(origin: &Origin) -> bool {
    matches!(origin, Origin::Archive { archive: None, .. })
}

async fn resolve(inner: &Inner, message: &Message, origin: &Origin) -> Option<Context> {
    let me = inner.me().clone();
    if message.type_ == MessageType::Groupchat {
        let from = message.from.as_ref()?;
        let room = from.to_bare();
        if let Origin::Archive { archive, .. } = origin {
            if archive.as_ref() != Some(&room) {
                return None;
            }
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
        return Some(Context {
            conversation: room.clone(),
            kind: ConversationKind::Group,
            author: Author { outgoing, jid: outgoing.then(|| me.to_string()), nick: sender_nick, occupant_id },
            peer: Jid::from(room),
        });
    }
    let (peer, outgoing) = match origin {
        Origin::CarbonSent => (message.to.as_ref()?.to_bare(), true),
        Origin::CarbonReceived | Origin::Live => (message.from.as_ref()?.to_bare(), false),
        Origin::Archive { .. } => {
            let from = message.from.as_ref()?.to_bare();
            if from == me { (message.to.as_ref()?.to_bare(), true) } else { (from, false) }
        }
    };
    // Private messages through a room aren't one-to-one chats with the room.
    if inner.rt().rooms.contains_key(&peer) {
        return None;
    }
    Some(Context {
        conversation: peer.clone(),
        kind: ConversationKind::Chat,
        author: Author {
            outgoing,
            jid: Some(if outgoing { me.to_string() } else { peer.to_string() }),
            nick: None,
            occupant_id: None,
        },
        peer: Jid::from(peer),
    })
}

/// The body to show, after decryption and with reply fallbacks taken out. `Err` means the
/// message is refused (a body over the limit).
async fn read_body(
    inner: &Inner,
    message: &mut Message,
    encrypted: &mut bool,
) -> std::result::Result<Option<String>, ()> {
    if let Some(provider) = inner.encryption() {
        let namespaces = provider.namespaces();
        if let Some(position) = message.payloads.iter().position(|p| namespaces.iter().any(|n| p.has_ns(n.as_str()))) {
            *encrypted = true;
            let element = message.payloads[position].clone();
            let from = message.from.clone().unwrap_or_else(|| Jid::from(inner.me().clone()));
            match provider.decrypt(&from, element).await {
                Ok(decrypted) => {
                    let mut plain_body = None;
                    for payload in decrypted.payloads {
                        if payload.is("body", ns::JABBER_CLIENT) {
                            plain_body = Some(payload.text());
                        } else {
                            message.payloads.push(payload);
                        }
                    }
                    if let Some(body) = plain_body {
                        message.bodies = BTreeMap::from([(Lang::new(), body)]);
                    }
                }
                Err(error) => tracing::info!(%error, "couldn't decrypt a message"),
            }
        }
    } else if message.payloads.iter().any(|p| {
        p.name() == "encrypted" && (p.has_ns("urn:xmpp:omemo:2") || p.has_ns("eu.siacs.conversations.axolotl"))
    }) {
        *encrypted = true;
    }
    let Some((_, raw)) = message.get_best_body_cloned(vec![]) else { return Ok(None) };
    if raw.len() > crate::limits::MAX_BODY_BYTES {
        return Err(());
    }
    let ranges: Vec<(usize, usize)> = message
        .payloads
        .iter()
        .filter(|p| p.is("fallback", NS_FALLBACK))
        .filter_map(|p| Fallback::try_from(p.clone()).ok())
        .filter(|f| f.for_.as_deref() == Some(NS_REPLY))
        .flat_map(|f| f.bodies.into_iter().filter_map(|b| Some((b.start?, b.end?))))
        .collect();
    let body = if ranges.is_empty() { raw } else { strip_fallback(&raw, &ranges) };
    Ok(clean_body(&body))
}

fn attachment_of(message: &Message, allow_loopback_http: bool) -> Option<Attachment> {
    let oob = payload::<Oob>(&message.payloads, "x", ns::OOB)?;
    let url = checked_url(&oob.url, allow_loopback_http)?;
    let name = url
        .path_segments()
        .and_then(|mut s| s.next_back().map(str::to_owned))
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_file_name(&percent_decode(&s)));
    Some(Attachment {
        url: url.to_string(),
        name,
        mime: None,
        size: None,
        description: oob.desc.as_deref().and_then(|d| clean_line(d, MAX_SUBJECT_CHARS)),
    })
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(high << 4 | low);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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

async fn mark_failed(inner: &Inner, id: &str) {
    let id = id.to_owned();
    let result = inner
        .store
        .call(move |c| {
            let Some((message, conversation)) = store::own_message_by_wire_id(c, &id)? else { return Ok(None) };
            store::set_send_state(c, message, SendState::Failed)?;
            Ok(Some((message, conversation)))
        })
        .await;
    if let Ok(Some((message, conversation))) = result {
        let mut effects = Effects::default();
        effects.update(&conversation, message);
        emit_effects(inner, effects).await;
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
        if origin == Origin::Live {
            if let Some(id) = &message.id {
                mark_failed(inner, &id.0).await;
            }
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
    let mut encrypted = false;
    let Ok(body) = read_body(inner, &mut message, &mut encrypted).await else {
        tracing::warn!("dropping a message with an oversized body");
        return;
    };
    let conversation = cx.conversation.to_string();
    let kind = cx.kind;

    if let Some(replace) = payload::<Replace>(&message.payloads, "replace", ns::MESSAGE_CORRECT) {
        let (Some(body), Some(original)) = (body, clean_id(&replace.id.0)) else { return };
        let author = cx.author.clone();
        let key = conversation.clone();
        let changed = inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok(None) };
                store::apply_correction(c, conv, kind, &original, &author, &body)
            })
            .await;
        if let Ok(Some(id)) = changed {
            effects.update(&conversation, id);
            effects.conversations = true;
        }
        return;
    }

    if let Some(retract) = payload::<Retract>(&message.payloads, "retract", NS_RETRACT) {
        let Some(target) = clean_id(&retract.id) else { return };
        let from_room = message.from.as_ref().is_some_and(|f| f.resource().is_none());
        let moderated = retract.moderated.is_some();
        if moderated && !(kind == ConversationKind::Group && from_room) {
            return;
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
        return;
    }

    if let Some(reactions) = payload::<Reactions>(&message.payloads, "reactions", ns::REACTIONS) {
        let Some(target) = clean_id(&reactions.id) else { return };
        let mut emojis: Vec<String> = reactions.reactions.iter().filter_map(|r| clean_reaction(&r.emoji)).collect();
        emojis.sort();
        emojis.dedup();
        emojis.truncate(MAX_REACTIONS_PER_SENDER);
        let own = cx.author.outgoing;
        let sender = reaction_key(inner, &cx);
        let Some(sender) = sender else { return };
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
        return;
    }

    if kind == ConversationKind::Chat && !cx.author.outgoing {
        if let Some(receipt) = payload::<ReceiptReceived>(&message.payloads, "received", ns::RECEIPTS) {
            if let Some(id) = clean_id(&receipt.id) {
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
        }
    }

    if let Some(displayed) = payload::<Displayed>(&message.payloads, "displayed", ns::DISPLAYED_MARKERS) {
        if let Some(id) = clean_id(&displayed.id.0) {
            let key = conversation.clone();
            let mine = cx.author.outgoing;
            let changed = inner
                .store
                .call(move |c| {
                    let Some(conv) = store::conversation_id(c, &key)? else { return Ok((false, Vec::new())) };
                    if mine {
                        Ok((store::mark_read_up_to_ref(c, conv, kind, &id)?, Vec::new()))
                    } else if kind == ConversationKind::Chat {
                        Ok((false, store::mark_displayed_up_to(c, conv, kind, &id)?))
                    } else {
                        // In rooms a marker is one person's; showing "read" needs everyone's.
                        Ok((false, Vec::new()))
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
    }

    if origin == Origin::Live && !cx.author.outgoing {
        if let Some(state) = message
            .payloads
            .iter()
            .find(|p| p.has_ns(ns::CHATSTATES))
            .and_then(|p| WireChatState::try_from(p.clone()).ok())
        {
            let from = cx.author.nick.clone().or_else(|| cx.author.jid.clone()).unwrap_or_default();
            inner.emit(XmppEvent::Typing {
                conversation: cx.conversation.clone(),
                from,
                state: wire_chat_state(&state),
            });
        }
    }

    if kind == ConversationKind::Group && body.is_none() && !message.subjects.is_empty() {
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
    let attachment = attachment_of(&message, inner.allow_loopback_http());
    // Clients send the file's URL as the body too, for those without OOB.
    let body = match (&attachment, body) {
        (Some(a), Some(b)) if b.trim() == a.url => None,
        (_, body) => body,
    };
    if body.is_none() && attachment.is_none() && tombstone.is_none() {
        return;
    }
    let stanza_id = match &origin {
        Origin::Archive { id, .. } => clean_id(id),
        _ => {
            let by: BareJid = match kind {
                ConversationKind::Chat => inner.me().clone(),
                ConversationKind::Group => cx.conversation.clone(),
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
    let reply = payload::<Reply>(&message.payloads, "reply", NS_REPLY)
        .and_then(|r| Some((clean_id(&r.id)?, r.to.map(|t| t.to_string()))));
    let new = NewMessage {
        outgoing: cx.author.outgoing,
        sender_jid: cx.author.jid.clone().filter(|_| kind == ConversationKind::Chat || cx.author.outgoing),
        sender_nick: cx.author.nick.clone(),
        occupant_id: cx.author.occupant_id.clone(),
        message_id: message.id.as_ref().and_then(|id| clean_id(&id.0)),
        origin_id: payload::<OriginId>(&message.payloads, "origin-id", ns::SID).and_then(|o| clean_id(&o.id)),
        stanza_id,
        body,
        attachment,
        timestamp_ms,
        reply,
        send_state: None,
        encrypted,
        markable: has_payload(&message.payloads, "markable", ns::DISPLAYED_MARKERS),
        retracted: tombstone.map(|t| crate::models::Retraction { by_moderator: t.moderated.is_some(), reason: None }),
    };
    let key = conversation.clone();
    let stored = inner
        .store
        .transaction(move |c| {
            let conv = store::ensure_conversation(c, &key, kind)?;
            store::insert_message(c, conv, &new)
        })
        .await;
    match stored {
        Ok(Stored::New(id)) => {
            effects.add(&conversation, id);
            let wants_receipt = has_payload(&message.payloads, "request", ns::RECEIPTS);
            if wants_receipt && origin == Origin::Live && kind == ConversationKind::Chat && !cx.author.outgoing {
                send_receipt(inner, &cx, &message).await;
            }
        }
        Ok(Stored::Merged(id)) => effects.update(&conversation, id),
        Ok(Stored::Duplicate(_)) => {}
        Err(error) => tracing::warn!(%error, "couldn't store a message"),
    }
    let _ = is_own_archive(&origin);
}

/// Who a reaction is from, as stored: the address in one-to-one chats, the occupant id (or
/// nickname) in rooms.
fn reaction_key(inner: &Inner, cx: &Context) -> Option<String> {
    match cx.kind {
        ConversationKind::Chat if cx.author.outgoing => Some(inner.me().to_string()),
        ConversationKind::Chat => cx.author.jid.clone(),
        ConversationKind::Group => cx.author.occupant_id.clone().or_else(|| cx.author.nick.clone()),
    }
}

/// Delivery receipts only go to people who may see our presence anyway: a receipt says we're
/// online (XEP-0184 §8).
async fn send_receipt(inner: &Inner, cx: &Context, message: &Message) {
    let Some(id) = message.id.as_ref().and_then(|id| clean_id(&id.0)) else { return };
    let key = cx.conversation.to_string();
    let subscription = inner.store.call(move |c| store::roster_subscription(c, &key)).await.ok().flatten();
    if !subscription.is_some_and(crate::models::Subscription::shares_ours) {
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

fn dispatch(inner: Arc<Inner>, outbox_id: i64, row: Option<MessageId>, message: Message) {
    if !inner.rt().in_flight.insert(outbox_id) {
        return;
    }
    tokio::spawn(async move {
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
        let changed = inner
            .store
            .call(move |c| {
                store::outbox_remove(c, outbox_id)?;
                let Some(row) = row else { return Ok(None) };
                store::set_send_state(c, row, state)?;
                Ok(store::message(c, row)?.map(|m| m.conversation.to_string()))
            })
            .await;
        if let (Ok(Some(conversation)), Some(row)) = (changed, row) {
            let mut effects = Effects::default();
            effects.update(&conversation, row);
            emit_effects(&inner, effects).await;
        }
    });
}

/// Sends whatever the outbox still holds (after a fresh session, or a restart).
pub(crate) async fn flush_outbox(inner: &Arc<Inner>) {
    let Ok(entries) = inner.store.call(store::outbox).await else { return };
    for entry in entries {
        if inner.rt().in_flight.contains(&entry.id) {
            continue;
        }
        let Some(message) = from_xml(&entry.stanza).and_then(|el| Message::try_from(el).ok()) else {
            let _ = inner.store.call(move |c| store::outbox_remove(c, entry.id)).await;
            continue;
        };
        dispatch(inner.clone(), entry.id, entry.message_row.map(MessageId), message);
    }
}

/// Options for [`XmppAccount::send_message`].
#[derive(Debug, Clone, Default)]
pub struct SendOptions {
    /// Answer this message (XEP-0461).
    pub reply_to: Option<MessageId>,
    /// Encrypt with the installed provider (see [`crate::omemo`]).
    pub encrypt: bool,
    /// A file already uploaded (its https URL), sent with XEP-0066.
    pub attachment: Option<Attachment>,
}

const RETRACT_FALLBACK: &str =
    "This person attempted to retract a previous message, but it's unsupported by your client.";
const ENCRYPTED_FALLBACK: &str = "This message is encrypted, and your client can't read it.";

impl XmppAccount {
    async fn kind_of(&self, jid: &BareJid) -> Result<ConversationKind> {
        if self.inner.rt().rooms.contains_key(jid) {
            return Ok(ConversationKind::Group);
        }
        let key = jid.to_string();
        Ok(self.inner.store.call(move |c| store::conversation_kind(c, &key)).await?.unwrap_or(ConversationKind::Chat))
    }

    fn my_room_nick(&self, room: &BareJid) -> Option<String> {
        self.inner.rt().rooms.get(room).map(|r| r.nick.clone())
    }

    /// Conversations, newest activity first.
    pub async fn conversations(&self, offset: usize, limit: usize) -> Result<Vec<Conversation>> {
        self.inner.store.call(move |c| store::conversations(c, offset, limit)).await
    }

    pub async fn conversation(&self, jid: &BareJid) -> Result<Option<Conversation>> {
        let key = jid.to_string();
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
        conversation: &BareJid,
        before: Option<MessageId>,
        limit: usize,
    ) -> Result<MessagePage> {
        let key = conversation.to_string();
        self.inner.store.call(move |c| store::messages_page(c, &key, before, limit)).await
    }

    pub async fn message(&self, id: MessageId) -> Result<Option<Record>> {
        self.inner.store.call(move |c| store::message(c, id)).await
    }

    pub async fn set_archived(&self, conversation: &BareJid, archived: bool) -> Result<()> {
        let key = conversation.to_string();
        if !self.inner.store.call(move |c| store::set_archived(c, &key, archived)).await? {
            return Err(XmppError::NotFound);
        }
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(())
    }

    /// Sends a message; it's stored right away (as pending) and goes out as soon as there's a
    /// connection. Returns the stored message.
    pub async fn send_message(&self, to: &BareJid, body: &str, options: SendOptions) -> Result<Record> {
        let text = clean_body(body);
        if body.len() > crate::limits::MAX_BODY_BYTES {
            return Err(XmppError::TooLarge { max_bytes: Some(crate::limits::MAX_BODY_BYTES as u64) });
        }
        if text.is_none() && options.attachment.is_none() {
            return Err(XmppError::invalid("empty message"));
        }
        let kind = self.kind_of(to).await?;
        let id = new_id();
        let mut message = Message::new(Some(Jid::from(to.clone())));
        message.type_ = match kind {
            ConversationKind::Chat => MessageType::Chat,
            ConversationKind::Group => MessageType::Groupchat,
        };
        message.id = Some(Id(id.clone()));
        message.payloads.push(OriginId { id: id.clone() }.into());
        message.payloads.push(Markable.into());
        if kind == ConversationKind::Chat {
            message.payloads.push(ReceiptRequest.into());
            message.payloads.push(WireChatState::Active.into());
        }

        let mut wire_body = text.clone().unwrap_or_default();
        let mut reply_ref = None;
        if let Some(target) = options.reply_to {
            let original = self.message(target).await?.ok_or(XmppError::NotFound)?;
            let ref_id = match kind {
                ConversationKind::Chat => original.message_id.clone().or(original.origin_id.clone()),
                ConversationKind::Group => original.stanza_id.clone(),
            }
            .ok_or(XmppError::NotFound)?;
            let reply_to: Option<Jid> = match kind {
                ConversationKind::Chat => original.sender.jid.clone().map(Jid::from),
                ConversationKind::Group => original
                    .sender
                    .nick
                    .as_deref()
                    .and_then(|nick| jid::ResourcePart::new(nick).ok())
                    .map(|nick| Jid::from(to.with_resource(&nick))),
            };
            let quote: String = original
                .body
                .as_deref()
                .unwrap_or_default()
                .lines()
                .take(3)
                .map(|line| format!("> {line}\n"))
                .collect();
            if !quote.is_empty() {
                let len = quote.chars().count();
                wire_body = format!("{quote}{wire_body}");
                message.payloads.push(
                    Fallback {
                        for_: Some(NS_REPLY.to_owned()),
                        bodies: vec![FallbackRange { start: Some(0), end: Some(len) }],
                    }
                    .into(),
                );
            }
            message.payloads.push(Reply { to: reply_to.clone(), id: ref_id.clone() }.into());
            reply_ref = Some((ref_id, reply_to.map(|j| j.to_string())));
        }
        if let Some(attachment) = &options.attachment {
            let url = checked_url(&attachment.url, self.inner.allow_loopback_http())
                .ok_or_else(|| XmppError::invalid("attachments need an https URL"))?;
            message.payloads.push(Oob { url: url.to_string(), desc: attachment.description.clone() }.into());
            if wire_body.is_empty() {
                wire_body = url.to_string();
            }
        }
        if options.encrypt {
            let provider = self.inner.encryption().ok_or(XmppError::Unsupported { feature: "encryption".into() })?;
            let body_element = Element::builder("body", ns::JABBER_CLIENT).append(wire_body.clone()).build();
            let recipients = vec![to.clone()];
            let encrypted = provider.encrypt(to, &recipients, vec![body_element]).await?;
            message.payloads.extend(encrypted);
            wire_body = ENCRYPTED_FALLBACK.to_owned();
        }
        message.bodies.insert(Lang::new(), wire_body);
        message.payloads.push(StoreHint.into());

        let me = self.jid().to_string();
        let new = NewMessage {
            outgoing: true,
            sender_jid: Some(me),
            sender_nick: if kind == ConversationKind::Group { self.my_room_nick(to) } else { None },
            occupant_id: None,
            message_id: Some(id.clone()),
            origin_id: Some(id),
            stanza_id: None,
            body: text,
            attachment: options.attachment.clone(),
            timestamp_ms: now_ms(),
            reply: reply_ref,
            send_state: Some(SendState::Pending),
            encrypted: options.encrypt,
            markable: true,
            retracted: None,
        };
        let key = to.to_string();
        let stored = self
            .inner
            .store
            .transaction(move |c| {
                let conv = store::ensure_conversation(c, &key, kind)?;
                store::insert_message(c, conv, &new)
            })
            .await?;
        let row = stored.id();
        send_reliably(&self.inner, message, Some(row)).await?;
        let record = self.message(row).await?.ok_or(XmppError::NotFound)?;
        self.inner.emit(XmppEvent::MessagesAdded { conversation: to.clone(), messages: vec![record.clone()] });
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(record)
    }

    async fn own_message(&self, id: MessageId) -> Result<(Record, ConversationKind)> {
        let message = self.message(id).await?.ok_or(XmppError::NotFound)?;
        let kind = self.kind_of(&message.conversation).await?;
        Ok((message, kind))
    }

    fn base_message(&self, to: &BareJid, kind: ConversationKind) -> Message {
        let id = new_id();
        let mut message = Message::new(Some(Jid::from(to.clone())));
        message.type_ = match kind {
            ConversationKind::Chat => MessageType::Chat,
            ConversationKind::Group => MessageType::Groupchat,
        };
        message.id = Some(Id(id.clone()));
        message.payloads.push(OriginId { id }.into());
        message
    }

    /// Replaces the text of one of my messages (XEP-0308).
    pub async fn correct_message(&self, id: MessageId, body: &str) -> Result<Record> {
        let (original, kind) = self.own_message(id).await?;
        if !original.is_outgoing || original.retraction.is_some() {
            return Err(XmppError::Forbidden { message: "only your own messages can be corrected".into() });
        }
        let text = clean_body(body).ok_or_else(|| XmppError::invalid("empty message"))?;
        let target = original.message_id.clone().or(original.origin_id.clone()).ok_or(XmppError::NotFound)?;
        let mut message = self.base_message(&original.conversation, kind);
        message.bodies.insert(Lang::new(), text.clone());
        message.payloads.push(Replace { id: Id(target.clone()) }.into());
        message.payloads.push(StoreHint.into());
        let key = original.conversation.to_string();
        let me = Author { outgoing: true, jid: Some(self.jid().to_string()), ..Default::default() };
        self.inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok(None) };
                store::apply_correction(c, conv, kind, &target, &me, &text)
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
            ConversationKind::Chat => original.message_id.clone().or(original.origin_id.clone()),
            ConversationKind::Group => original.stanza_id.clone(),
        }
        .ok_or(XmppError::NotFound)?;
        let mut message = self.base_message(&original.conversation, kind);
        message.bodies.insert(Lang::new(), RETRACT_FALLBACK.to_owned());
        message.payloads.push(Retract { id: target.clone(), moderated: None, reason: None }.into());
        message.payloads.push(Fallback { for_: Some(NS_RETRACT.to_owned()), bodies: Vec::new() }.into());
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
            ConversationKind::Chat => target.message_id.clone().or(target.origin_id.clone()),
            ConversationKind::Group => target.stanza_id.clone(),
        }
        .ok_or(XmppError::NotFound)?;
        let mut message = self.base_message(&target.conversation, kind);
        message.payloads.push(
            Reactions { id: ref_id.clone(), reactions: emojis.iter().map(|e| Reaction { emoji: e.clone() }).collect() }
                .into(),
        );
        message.payloads.push(StoreHint.into());
        let sender = match kind {
            ConversationKind::Chat => self.jid().to_string(),
            ConversationKind::Group => {
                let rt = self.inner.rt();
                let room = rt.rooms.get(&target.conversation);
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

    /// Marks a conversation read here and tells the sender (and my other devices) with a chat
    /// marker (XEP-0333).
    pub async fn mark_read(&self, conversation: &BareJid) -> Result<()> {
        let kind = self.kind_of(conversation).await?;
        let key = conversation.to_string();
        let latest = self
            .inner
            .store
            .call(move |c| {
                let Some(conv) = store::conversation_id(c, &key)? else { return Ok(None) };
                let marker = store::latest_markable(c, conv, kind)?;
                if let Some(ts) = store::latest_timestamp(c, conv)? {
                    store::mark_read_up_to(c, conv, ts)?;
                }
                Ok(marker)
            })
            .await?;
        self.inner.emit(XmppEvent::ConversationsChanged);
        let Some((_, ref_id, _)) = latest else { return Ok(()) };
        let mut message = self.base_message(conversation, kind);
        message.payloads.push(Displayed { id: Id(ref_id) }.into());
        message.payloads.push(StoreHint.into());
        // Markers are best effort: losing one only delays the read state.
        if self.inner.link.state().is_connected() {
            self.inner.link.send_now(message);
        }
        Ok(())
    }

    /// Typing notifications (XEP-0085). Not stored, not retried.
    pub fn send_chat_state(&self, conversation: &BareJid, state: ChatState) {
        let kind = if self.inner.rt().rooms.contains_key(conversation) {
            ConversationKind::Group
        } else {
            ConversationKind::Chat
        };
        let mut message = Message::new(Some(Jid::from(conversation.clone())));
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
        if self.inner.link.state().is_connected() {
            self.inner.link.send_now(message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoding_handles_bad_escapes() {
        assert_eq!(percent_decode("a%20b.jpg"), "a b.jpg");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
    }

    #[test]
    fn attachments_need_https() {
        let mut message = Message::new(None);
        message.payloads.push(Oob { url: "http://evil.example/x.jpg".into(), desc: None }.into());
        assert!(attachment_of(&message, false).is_none());
        let mut message = Message::new(None);
        message.payloads.push(Oob { url: "https://up.example/a/..%2F..%2Fphoto.jpg".into(), desc: None }.into());
        let attachment = attachment_of(&message, false).expect("https passes");
        assert_eq!(attachment.name.as_deref(), Some("photo.jpg"));
    }
}
