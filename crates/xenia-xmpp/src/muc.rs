//! Group chats (XEP-0045): joining, creating (instant or configured rooms, status 201), leaving,
//! occupants with occupant ids (XEP-0421), room archives, self-ping (XEP-0410), invitations
//! (XEP-0249 direct and mediated), subjects and moderation (XEP-0425).

use std::{collections::HashSet, sync::Arc};

use jid::{BareJid, Jid, ResourcePart};
use minidom::Element;
use tokio::sync::oneshot;
use xmpp_parsers::{
    data_forms::{DataForm, DataFormType},
    message::{Lang, Message, MessageType},
    muc::{
        Muc,
        muc::History,
        user::{Invite, MucUser, Status},
    },
    ns,
    occupant_id::OccupantId,
    ping::Ping,
    presence::{Presence, Type as PresenceType},
};

use crate::{
    XmppAccount,
    account::{Inner, RoomState},
    error::{Result, XmppError},
    limits::{
        MAX_JOINED_ROOMS, MAX_NAME_CHARS, MAX_OCCUPANTS, MAX_SUBJECT_CHARS, ROOM_JOIN_CONCURRENCY, clean_id, clean_line,
    },
    models::{Availability, ConversationKind, MessageId, Occupant, RoomInvitation, XmppEvent},
    payloads::{DirectInvite, Moderate, MucOwner, NS_CONFERENCE, RetractRequest},
    store,
    util::{new_id, now_ms, payload},
};

/// How a new room is set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomOptions {
    pub name: Option<String>,
    /// Kept when everyone leaves.
    pub persistent: bool,
    /// Only people with membership can join (private groups).
    pub members_only: bool,
    /// Listed in the service's room directory.
    pub public: bool,
    /// Everyone sees real addresses (needed for OMEMO in groups).
    pub non_anonymous: bool,
    /// Joining needs this password. It's kept in the secret store, like the ones given to
    /// `join_room`.
    pub password: Option<String>,
}

impl Default for RoomOptions {
    fn default() -> Self {
        Self { name: None, persistent: true, members_only: true, public: false, non_anonymous: true, password: None }
    }
}

fn status_has(user: &MucUser, status: Status) -> bool {
    user.status.contains(&status)
}

fn occupant_from(nick: &str, presence: &Presence, user: Option<&MucUser>) -> Occupant {
    let item = user.and_then(|u| u.items.first());
    Occupant {
        nick: nick.to_owned(),
        occupant_id: payload::<OccupantId>(&presence.payloads, "occupant-id", ns::OID).and_then(|o| clean_id(&o.id)),
        jid: item.and_then(|i| i.jid.as_ref()).map(|j| j.to_bare()),
        role: item.map(|i| format!("{:?}", i.role).to_lowercase()).unwrap_or_else(|| "none".into()),
        affiliation: item.map(|i| format!("{:?}", i.affiliation).to_lowercase()).unwrap_or_else(|| "none".into()),
        availability: if presence.show.is_some() { Availability::Away } else { Availability::Available },
    }
}

pub(crate) async fn handle_presence(inner: &Arc<Inner>, presence: Presence) {
    let Some(from) = presence.from.clone() else { return };
    let room = from.to_bare();
    let Some(nick) = from.resource().map(|r| r.as_str().to_owned()) else {
        // The room itself (an error for a join without a nick, or a destroyed room).
        if presence.type_ == PresenceType::Error {
            fail_join(inner, &room, XmppError::NotFound);
        }
        return;
    };
    let user = payload::<MucUser>(&presence.payloads, "x", ns::MUC_USER);
    let is_self = {
        let rt = inner.rt();
        let Some(state) = rt.rooms.get(&room) else { return };
        user.as_ref().is_some_and(|u| status_has(u, Status::SelfPresence)) || state.nick == nick
    };
    match presence.type_ {
        PresenceType::Error => {
            if is_self {
                let error =
                    payload::<xmpp_parsers::stanza_error::StanzaError>(&presence.payloads, "error", ns::DEFAULT_NS)
                        .map(|e| join_error(&e))
                        .unwrap_or(XmppError::Forbidden { message: String::new() });
                fail_join(inner, &room, error);
            }
        }
        PresenceType::None => {
            let occupant = occupant_from(&nick, &presence, user.as_ref());
            let created = user.as_ref().is_some_and(|u| status_has(u, Status::RoomHasBeenCreated));
            if let (Some(oid), Some(jid)) = (&occupant.occupant_id, &occupant.jid) {
                crate::chat::remember_occupant(inner, &room, oid, jid).await;
            }
            let joined_now = {
                let mut rt = inner.rt();
                let Some(state) = rt.rooms.get_mut(&room) else { return };
                if state.occupants.len() < MAX_OCCUPANTS || state.occupants.contains_key(&nick) {
                    state.occupants.insert(nick.clone(), occupant.clone());
                }
                if is_self {
                    state.nick = nick.clone();
                    state.my_occupant_id = occupant.occupant_id.clone();
                    let first = !state.joined;
                    state.joined = true;
                    if let Some(waiter) = state.joining.take() {
                        let _ = waiter.send(Ok(created));
                    }
                    first
                } else {
                    false
                }
            };
            if joined_now {
                let key = room.to_string();
                let _ = inner
                    .store
                    .call(move |c| store::set_conversation_fields(c, &key, None, None, Some(Some(&nick)), Some(true)))
                    .await;
            }
            inner.emit(XmppEvent::OccupantsChanged { room });
        }
        PresenceType::Unavailable => {
            let renamed = user.as_ref().is_some_and(|u| status_has(u, Status::NewNick));
            let removed = user.as_ref().is_some_and(|u| {
                status_has(u, Status::Kicked)
                    || status_has(u, Status::Banned)
                    || status_has(u, Status::RemovalFromRoom)
                    || status_has(u, Status::ConfigMembersOnly)
            });
            {
                let mut rt = inner.rt();
                if let Some(state) = rt.rooms.get_mut(&room) {
                    state.occupants.remove(&nick);
                }
            }
            if is_self && !renamed {
                inner.rt().rooms.remove(&room);
                let key = room.to_string();
                let _ = inner
                    .store
                    .call(move |c| store::set_conversation_fields(c, &key, None, None, None, Some(false)))
                    .await;
                let error = removed.then(|| XmppError::Forbidden { message: "removed from the room".into() });
                inner.emit(XmppEvent::RoomLeft { room: room.clone(), error });
                inner.emit(XmppEvent::ConversationsChanged);
            }
            inner.emit(XmppEvent::OccupantsChanged { room });
        }
        _ => {}
    }
}

/// A room refusing a join: a nickname that's too long or otherwise not allowed reads as one
/// that's taken, so another can be tried.
fn join_error(error: &xmpp_parsers::stanza_error::StanzaError) -> XmppError {
    match error.defined_condition {
        xmpp_parsers::stanza_error::DefinedCondition::NotAcceptable => XmppError::NicknameConflict,
        _ => XmppError::from_stanza_error(error),
    }
}

fn is_nick_error(error: &XmppError) -> bool {
    matches!(error, XmppError::NicknameConflict | XmppError::InvalidInput { .. })
}

/// Servers commonly cap nicknames near here.
const MAX_FALLBACK_NICK_CHARS: usize = 48;

/// Nicknames to try for a room, best first: the one asked for, the same without characters a
/// nickname can't have, the account's own name, then that with a short suffix. Only ones that
/// are valid nicknames at all.
fn nick_candidates(preferred: &str, localpart: &str, suffix: &str) -> Vec<String> {
    let asked = clean_line(preferred, MAX_NAME_CHARS);
    let sanitized = asked.as_deref().and_then(|nick| {
        let kept: String = nick.chars().filter(|c| ResourcePart::new(c.encode_utf8(&mut [0; 4])).is_ok()).collect();
        clean_line(&kept, MAX_FALLBACK_NICK_CHARS)
    });
    let mut out: Vec<String> = Vec::new();
    for nick in
        [asked, sanitized, Some(localpart.to_owned()), Some(format!("{localpart}-{suffix}"))].into_iter().flatten()
    {
        if ResourcePart::new(&nick).is_ok() && !out.contains(&nick) {
            out.push(nick);
        }
    }
    out
}

/// Joins a room the account should be in, trying [`nick_candidates`] while the room refuses
/// the nickname.
async fn join_any_nick(inner: &Arc<Inner>, room: &BareJid, nick: &str, password: Option<&str>) -> Result<bool> {
    let localpart = inner.me().node().map_or_else(|| "me".to_owned(), |n| n.as_str().to_owned());
    let suffix: String = new_id().chars().filter(char::is_ascii_alphanumeric).take(4).collect();
    let mut last = XmppError::invalid("no usable nickname");
    for candidate in nick_candidates(nick, &localpart, &suffix) {
        match join(inner, room, &candidate, password, None).await {
            Err(error) if is_nick_error(&error) => {
                tracing::debug!(%room, "the room refused a nickname; trying another");
                last = error;
            }
            outcome => return outcome,
        }
    }
    Err(last)
}

fn fail_join(inner: &Inner, room: &BareJid, error: XmppError) {
    let mut rt = inner.rt();
    let waiter = rt.rooms.get_mut(room).and_then(|s| s.joining.take());
    if let Some(waiter) = waiter {
        rt.rooms.remove(room);
        let _ = waiter.send(Err(error));
    }
}

/// The longest invitation password kept.
const MAX_INVITE_PASSWORD_CHARS: usize = 256;

/// Invitations older than this in the archive aren't shown again on a new device.
const MAX_ARCHIVED_INVITE_AGE_MS: i64 = 14 * 24 * 60 * 60 * 1000;

/// Where an invitation came from: live, or from my archive (when it came while I was away),
/// with its id there and when it was sent.
pub(crate) enum InviteOrigin<'a> {
    Live,
    Archive { id: &'a str, sent_ms: i64 },
}

/// Invitations: direct (XEP-0249) from anyone not blocked, mediated only from the room.
/// Returns true when the message was one (and isn't a message to store).
pub(crate) async fn handle_invite(inner: &Arc<Inner>, message: &mut Message, origin: InviteOrigin<'_>) -> bool {
    let Some(from) = message.from.clone() else { return false };
    let is_invite = message.payloads.iter().any(|p| {
        p.is("x", NS_CONFERENCE) || (p.is("x", ns::MUC_USER) && p.get_child("invite", ns::MUC_USER).is_some())
    });
    if is_invite && from.to_bare() == *inner.me() {
        // One I sent, as my archive or another device has it.
        return true;
    }
    let (archive_id, received_ms) = match origin {
        InviteOrigin::Archive { sent_ms, .. } if now_ms() - sent_ms > MAX_ARCHIVED_INVITE_AGE_MS => return is_invite,
        InviteOrigin::Archive { id, sent_ms } => (clean_id(id), sent_ms),
        InviteOrigin::Live => (own_archive_id(inner, message), now_ms()),
    };
    let seen = Seen { archive_id, received_ms };
    if let Some(direct) = payload::<DirectInvite>(&message.payloads, "x", NS_CONFERENCE) {
        let room = direct.jid.to_bare();
        if room.node().is_none() {
            return true;
        }
        let sender = from.to_bare();
        let (jid, domain) = (sender.to_string(), sender.domain().to_string());
        if inner.store.call(move |c| store::is_blocked(c, &jid, &domain)).await.unwrap_or(false) {
            return true;
        }
        let reason = direct.reason.as_deref().and_then(|r| clean_line(r, MAX_SUBJECT_CHARS));
        keep_invite(inner, room, sender, reason, direct.password.clone(), seen).await;
        return true;
    }
    if let Some(user) = payload::<MucUser>(&message.payloads, "x", ns::MUC_USER) {
        let Some(invite) = user.invite else { return false };
        if from.resource().is_some() || from.node().is_none() {
            return true;
        }
        let Some(claimed) = invite.from.map(|j| j.to_bare()) else { return true };
        let room = from.to_bare();
        let reason = invite.reason.as_deref().and_then(|r| clean_line(r, MAX_SUBJECT_CHARS));
        // Checking the service asks the network: not on the stanza loop.
        let inner = Arc::clone(inner);
        inner.spawner().spawn(async move {
            let (room_key, inviter_key) = (room.to_string(), claimed.to_string());
            let (room_domain, inviter_domain) = (room.domain().to_string(), claimed.domain().to_string());
            let blocked = inner
                .store
                .call(move |c| {
                    Ok(store::is_blocked(c, &room_key, &room_domain)?
                        || store::is_blocked(c, &inviter_key, &inviter_domain)?)
                })
                .await
                .unwrap_or(true);
            if blocked {
                return;
            }
            let verified = is_conference_service(&inner, &room).await;
            let inviter = mediated_inviter(&room, claimed, verified);
            keep_invite(&inner, room, inviter, reason, None, seen).await;
        });
        return true;
    }
    is_invite
}

/// Anyone can send a message shaped like a room's invitation from their own address and name
/// any inviter. Only a real group service vouches for who invited; otherwise the invitation is
/// shown as coming from the address it came from.
fn mediated_inviter(room: &BareJid, claimed: BareJid, from_conference_service: bool) -> BareJid {
    if from_conference_service { claimed } else { room.clone() }
}

async fn is_conference_service(inner: &Inner, room: &BareJid) -> bool {
    let Ok(service) = Jid::new(room.domain().as_str()) else { return false };
    match crate::disco::info(inner, service, None).await {
        Ok(info) => info.identities.iter().any(|i| i.category == "conference"),
        Err(_) => false,
    }
}

/// The id my archive gave a message that came live.
fn own_archive_id(inner: &Inner, message: &Message) -> Option<String> {
    message
        .payloads
        .iter()
        .filter(|p| p.is("stanza-id", ns::SID))
        .filter_map(|p| xmpp_parsers::stanza_id::StanzaId::try_from(p.clone()).ok())
        .find(|s| s.by.resource().is_none() && s.by.to_bare() == *inner.me())
        .and_then(|s| clean_id(&s.id))
}

/// When and as what an invitation arrived.
struct Seen {
    archive_id: Option<String>,
    received_ms: i64,
}

/// Keeps an invitation until it's answered, its password in the secret store. One to a room
/// I'm already in, or have saved, changes nothing, and so does one seen before.
async fn keep_invite(
    inner: &Inner,
    room: BareJid,
    from: BareJid,
    reason: Option<String>,
    password: Option<String>,
    seen: Seen,
) {
    if inner.rt().rooms.get(&room).is_some_and(|r| r.joined) {
        return;
    }
    let key = room.to_string();
    let saved = inner.store.call(move |c| Ok(store::bookmarks(c)?.iter().any(|b| b.room.as_str() == key))).await;
    if saved.unwrap_or(false) {
        return;
    }
    let invite = RoomInvitation {
        room: room.clone(),
        from: from.clone(),
        reason: reason.clone(),
        received_ms: seen.received_ms,
    };
    let id = seen.archive_id;
    match inner.store.call(move |c| store::room_invite_upsert(c, &invite, id.as_deref())).await {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            tracing::warn!(%error, "couldn't keep a group invitation");
            return;
        }
    }
    // A mediated invitation (no password) often arrives beside a direct one that has it: one
    // without a password keeps what's there.
    if let Some(password) =
        password.as_deref().filter(|p| !p.is_empty() && p.chars().count() <= MAX_INVITE_PASSWORD_CHARS)
        && !inner.config.secrets.save(&inner.config.invite_password_key(&room), password)
    {
        tracing::warn!("the secret store refused an invitation's password");
    }
    inner.emit(XmppEvent::RoomInvite { room, from, reason, password });
    inner.emit(XmppEvent::ConversationsChanged);
}

/// An invitation was answered (or the room joined some other way): forget it.
async fn forget_invite(inner: &Inner, room: &BareJid) -> bool {
    inner.config.secrets.delete(&inner.config.invite_password_key(room));
    let key = room.to_string();
    inner.store.call(move |c| store::room_invite_answer(c, &key)).await.unwrap_or(false)
}

/// A room says its configuration changed (status 104): its name may be new.
pub(crate) fn handle_config_change(inner: &Arc<Inner>, message: &Message) {
    let Some(from) = &message.from else { return };
    if from.resource().is_some() || message.type_ != MessageType::Groupchat {
        return;
    }
    let room = from.to_bare();
    if !inner.rt().rooms.get(&room).is_some_and(|r| r.joined) {
        return;
    }
    let changed = payload::<MucUser>(&message.payloads, "x", ns::MUC_USER)
        .is_some_and(|u| status_has(&u, Status::ConfigNonPrivacyRelated));
    if !changed {
        return;
    }
    let inner = inner.clone();
    inner.spawner().spawn(async move {
        let Ok(info) = crate::disco::info(&inner, Jid::from(room.clone()), None).await else { return };
        let name = info.identities.first().and_then(|i| i.name.as_deref()).and_then(|n| clean_line(n, MAX_NAME_CHARS));
        let key = room.to_string();
        let saved =
            inner.store.call(move |c| store::set_conversation_fields(c, &key, Some(name.as_deref()), None, None, None));
        if saved.await.is_ok() {
            inner.emit(XmppEvent::ConversationsChanged);
        }
    });
}

fn configured_form(mut form: DataForm, options: &RoomOptions) -> DataForm {
    form.type_ = DataFormType::Submit;
    let bool_value = |b: bool| if b { "1".to_owned() } else { "0".to_owned() };
    for field in &mut form.fields {
        let Some(var) = field.var.as_deref() else { continue };
        let value = match var {
            "muc#roomconfig_roomname" => options.name.clone(),
            "muc#roomconfig_persistentroom" => Some(bool_value(options.persistent)),
            "muc#roomconfig_membersonly" => Some(bool_value(options.members_only)),
            "muc#roomconfig_publicroom" => Some(bool_value(options.public)),
            "muc#roomconfig_whois" => Some(if options.non_anonymous { "anyone" } else { "moderators" }.to_owned()),
            "muc#roomconfig_passwordprotectedroom" => Some(bool_value(options.password.is_some())),
            "muc#roomconfig_roomsecret" => Some(options.password.clone().unwrap_or_default()),
            _ => None,
        };
        if let Some(value) = value {
            field.values = vec![value];
        }
        field.options.clear();
        field.label = None;
        field.desc = None;
    }
    form
}

pub(crate) async fn join(
    inner: &Arc<Inner>,
    room: &BareJid,
    nick: &str,
    password: Option<&str>,
    create: Option<&RoomOptions>,
) -> Result<bool> {
    if room.node().is_none() {
        return Err(XmppError::invalid("a room address has a name before the @"));
    }
    let nick = clean_line(nick, MAX_NAME_CHARS).ok_or_else(|| XmppError::invalid("empty nickname"))?;
    let resource = ResourcePart::new(&nick).map_err(XmppError::from)?;
    if inner.rt().rooms.get(room).is_some_and(|r| r.joined) {
        inner.rt().room_errors.remove(room);
        return Ok(false);
    }
    let info = crate::disco::info(inner, Jid::from(room.clone()), None).await;
    let (supports_mam, room_name, private) = match &info {
        Ok(info) => (
            info.features.contains(ns::MAM),
            info.identities.first().and_then(|i| i.name.as_deref()).and_then(|n| clean_line(n, MAX_NAME_CHARS)),
            is_private(&info.features),
        ),
        Err(XmppError::NotFound) if create.is_some() => {
            (true, None, create.is_some_and(|o| o.members_only && o.non_anonymous))
        }
        Err(error) => return Err(error.clone()),
    };
    // A password given now, else the one saved when we last joined (or from a bookmark).
    let password = password.map(str::to_owned).or_else(|| inner.room_password(room));
    let key = room.to_string();
    let name = create.and_then(|o| o.name.clone()).or(room_name);
    let saved_nick = nick.clone();
    inner
        .store
        .call(move |c| {
            store::ensure_conversation(c, &key, ConversationKind::Group)?;
            store::set_room_private(c, &key, private)?;
            store::set_conversation_fields(c, &key, Some(name.as_deref()), None, Some(Some(&saved_nick)), None)
        })
        .await?;
    let (tx, rx) = oneshot::channel();
    inner.rt().rooms.insert(
        room.clone(),
        RoomState { nick: nick.clone(), password: password.clone(), joining: Some(tx), private, ..Default::default() },
    );
    // With an archive, history comes from it (deduplicated); the room's own replay would
    // only repeat it without stanza-ids.
    let history = if supports_mam { History::new().with_maxstanzas(0) } else { History::new().with_maxstanzas(50) };
    let mut muc = Muc::new().with_history(history);
    if let Some(password) = &password {
        muc = muc.with_password(password.clone());
    }
    let mut presence = Presence::available().with_to(room.with_resource(&resource)).with_payload(muc);
    presence.payloads.extend(crate::disco::caps_elements(inner));
    inner.link.send(presence).await?;
    let created = match tokio::time::timeout(inner.config.timeouts.request, rx).await {
        Ok(Ok(outcome)) => outcome?,
        Ok(Err(_)) => return Err(XmppError::NotConnected),
        Err(_) => {
            inner.rt().rooms.remove(room);
            return Err(XmppError::Timeout);
        }
    };
    if created {
        // A new room stays locked until its owner configures it (XEP-0045 §10.1).
        let to = Some(Jid::from(room.clone()));
        let options = create.cloned().unwrap_or_default();
        let form = inner
            .link
            .iq_get(to.clone(), MucOwner { form: None })
            .await
            .ok()
            .flatten()
            .and_then(|el| MucOwner::try_from(el).ok())
            .and_then(|o| o.form);
        let submit = match form {
            Some(form) => configured_form(form, &options),
            // An instant room: accept the defaults.
            None => DataForm { type_: DataFormType::Submit, title: None, instructions: None, fields: Vec::new() },
        };
        inner.link.iq_set(to, MucOwner { form: Some(submit) }).await?;
        if let Some(password) = &options.password {
            inner.save_room_password(room, password);
        }
    } else if create.is_some() && info.is_ok() {
        tracing::debug!(%room, "room already existed; joined it");
    }
    if let Some(password) = &password {
        inner.save_room_password(room, password);
    }
    if private {
        let members = fetch_members(inner, room).await;
        if let Some(state) = inner.rt().rooms.get_mut(room) {
            state.members = members;
        }
    }
    forget_invite(inner, room).await;
    inner.rt().room_errors.remove(room);
    inner.emit(XmppEvent::RoomJoined { room: room.clone() });
    inner.emit(XmppEvent::ConversationsChanged);
    if supports_mam {
        let inner = inner.clone();
        let room = room.clone();
        inner.spawner().spawn(async move {
            if let Err(error) = crate::mam::catch_up(&inner, Some(&room)).await {
                tracing::warn!(%error, "room history catch-up failed");
            }
        });
    }
    Ok(created)
}

/// Members-only and showing real addresses to everyone: what OMEMO in a room needs.
pub(crate) fn is_private(features: &std::collections::BTreeSet<String>) -> bool {
    features.contains("muc_membersonly") && features.contains("muc_nonanonymous")
}

const NS_MUC_ADMIN: &str = "http://jabber.org/protocol/muc#admin";
/// The most members kept per room.
const MAX_MEMBERS: usize = 1_000;

/// The room's owners, admins and members by real address (XEP-0045 §9.5), for OMEMO. Rooms that
/// show real addresses let members read these lists; a refusal leaves just the occupants.
async fn fetch_members(inner: &Inner, room: &BareJid) -> HashSet<BareJid> {
    let mut members = HashSet::new();
    for affiliation in ["owner", "admin", "member"] {
        let mut item = Element::bare("item", NS_MUC_ADMIN);
        crate::util::set_attr(&mut item, "affiliation", affiliation);
        let query = Element::builder("query", NS_MUC_ADMIN).append(item).build();
        match inner.link.iq_get(Some(Jid::from(room.clone())), query).await {
            Ok(Some(answer)) => {
                for item in answer.children().filter(|c| c.is("item", NS_MUC_ADMIN)) {
                    if members.len() >= MAX_MEMBERS {
                        break;
                    }
                    if let Some(jid) = item.attr("jid").and_then(|j| Jid::new(j).ok()) {
                        members.insert(jid.to_bare());
                    }
                }
            }
            Ok(None) => {}
            Err(error) => tracing::debug!(%error, affiliation, "couldn't read a room's member list"),
        }
    }
    members
}

/// Rejoins every room we were in, and every bookmark set to autojoin, after a fresh session, a
/// few at a time. Each stays listed: one that can't be joined keeps why in `room_errors`.
pub(crate) async fn rejoin_all(inner: &Arc<Inner>) {
    let limit = MAX_JOINED_ROOMS + 1;
    let Ok(joined) = inner.store.call(move |c| store::joined_rooms(c, limit)).await else { return };
    let bookmarks = inner.store.call(store::bookmarks).await.unwrap_or_default();
    let default_nick = inner.me().node().map_or_else(|| "me".to_owned(), |n| n.as_str().to_owned());
    let mut rooms: Vec<(BareJid, String, Option<String>)> = joined
        .into_iter()
        .filter_map(|(jid, nick)| Some((BareJid::new(&jid).ok()?, nick.unwrap_or_else(|| default_nick.clone()), None)))
        .collect();
    let mut seen: HashSet<BareJid> = rooms.iter().map(|(room, ..)| room.clone()).collect();
    for bookmark in bookmarks.into_iter().filter(|b| b.autojoin) {
        if seen.insert(bookmark.room.clone()) {
            rooms.push((bookmark.room, bookmark.nick.unwrap_or_else(|| default_nick.clone()), bookmark.name));
        }
    }
    let over = rooms.len().saturating_sub(MAX_JOINED_ROOMS);
    let skipped: Vec<BareJid> = rooms.drain(rooms.len() - over..).map(|(room, ..)| room).collect();
    {
        let mut rt = inner.rt();
        rt.room_errors.retain(|room, _| seen.contains(room));
        for room in &skipped {
            rt.room_errors.insert(room.clone(), XmppError::other("too many groups to join"));
        }
    }
    if !skipped.is_empty() {
        tracing::warn!(skipped = skipped.len(), "more groups than are joined at once");
        inner.emit(XmppEvent::Error(XmppError::other(format!("only {MAX_JOINED_ROOMS} groups are joined"))));
    }
    let listed: Vec<(String, Option<String>)> = rooms
        .iter()
        .map(|(room, _, name)| (room.to_string(), name.clone()))
        .chain(skipped.iter().map(|r| (r.to_string(), None)))
        .collect();
    if inner.store.transaction(move |c| store::list_rooms(c, &listed)).await.is_ok() {
        inner.emit(XmppEvent::ConversationsChanged);
    }
    use futures_util::{StreamExt, stream};
    stream::iter(rooms)
        .for_each_concurrent(ROOM_JOIN_CONCURRENCY, |(room, nick, _)| async move {
            let password = inner.rt().rooms.remove(&room).and_then(|r| r.password);
            match join_any_nick(inner, &room, &nick, password.as_deref()).await {
                Ok(_) | Err(XmppError::NotConnected) => {}
                Err(error) => {
                    tracing::info!(%room, %error, "couldn't rejoin a room");
                    inner.rt().room_errors.insert(room.clone(), error.clone());
                    inner.emit(XmppEvent::RoomLeft { room, error: Some(error) });
                }
            }
        })
        .await;
}

/// XEP-0410: are we still in each room? A room that forgot us (it restarted, or a netsplit) is
/// joined again.
pub(crate) async fn self_ping_all(inner: &Arc<Inner>) {
    let rooms: Vec<(BareJid, String)> =
        inner.rt().rooms.iter().filter(|(_, s)| s.joined).map(|(r, s)| (r.clone(), s.nick.clone())).collect();
    for (room, nick) in rooms {
        let Ok(resource) = ResourcePart::new(&nick) else { continue };
        let to = Jid::from(room.with_resource(&resource));
        if let Err(XmppError::NotFound | XmppError::InvalidInput { .. } | XmppError::Forbidden { .. }) =
            inner.link.iq_get(Some(to), Ping).await
        {
            tracing::info!(%room, "no longer in the room; joining again");
            inner.rt().rooms.remove(&room);
            if let Err(error) = join(inner, &room, &nick, None, None).await {
                inner.emit(XmppEvent::RoomLeft { room, error: Some(error) });
            }
        }
    }
}

impl XmppAccount {
    /// The server's group chat service (XEP-0045), for creating rooms: the first component that
    /// offers `http://jabber.org/protocol/muc`. `None` when the server has none.
    pub async fn find_room_service(&self) -> Result<Option<BareJid>> {
        let domain = Jid::from(BareJid::from_parts(None, self.jid().domain()));
        let items = crate::disco::items(&self.inner, domain, None).await?;
        for item in items.items.iter().take(32) {
            if item.jid.node().is_some() || item.jid.resource().is_some() || item.node.is_some() {
                continue;
            }
            let Ok(info) = crate::disco::info(&self.inner, item.jid.clone(), None).await else { continue };
            if info.features.iter().any(|f| f == xmpp_parsers::ns::MUC)
                && info.identities.iter().any(|i| i.category == "conference")
            {
                return Ok(Some(item.jid.to_bare()));
            }
        }
        Ok(None)
    }

    /// Why a group that should be joined isn't, after the last attempt; `None` once it is.
    pub fn room_join_error(&self, room: &BareJid) -> Option<XmppError> {
        self.inner.rt().room_errors.get(room).cloned()
    }

    /// Joins a room with `nick`, then catches up on its archive.
    pub async fn join_room(&self, room: &BareJid, nick: &str, password: Option<&str>) -> Result<()> {
        join(&self.inner, room, nick, password, None).await.map(|_| ())
    }

    /// Creates a room (or joins it if it exists) and configures it. Returns true when it was
    /// newly created.
    pub async fn create_room(&self, room: &BareJid, nick: &str, options: RoomOptions) -> Result<bool> {
        join(&self.inner, room, nick, None, Some(&options)).await
    }

    /// The group invitations waiting for an answer, newest first.
    pub async fn room_invitations(&self) -> Result<Vec<RoomInvitation>> {
        self.inner.store.call(store::room_invites).await
    }

    /// Accepts an invitation: joins with `nick` and the password it came with (if any).
    pub async fn accept_room_invitation(&self, room: &BareJid, nick: &str) -> Result<()> {
        let password = self.inner.config.secrets.load(&self.inner.config.invite_password_key(room));
        join(&self.inner, room, nick, password.as_deref(), None).await.map(|_| ())
    }

    /// Declines an invitation: it's forgotten here. Returns whether there was one.
    pub async fn decline_room_invitation(&self, room: &BareJid) -> Result<bool> {
        let had = forget_invite(&self.inner, room).await;
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(had)
    }

    /// Whether I own a room I'm in: only owners change its configuration (XEP-0045 §10), its
    /// name included.
    pub fn is_room_owner(&self, room: &BareJid) -> bool {
        let rt = self.inner.rt();
        rt.rooms.get(room).and_then(|r| r.occupants.get(&r.nick)).is_some_and(|me| me.affiliation == "owner")
    }

    /// A room's name from its configuration (its disco#info identity): what an invitation, which
    /// names only the room's address, is shown as before joining.
    pub async fn room_name(&self, room: &BareJid) -> Result<Option<String>> {
        let info = crate::disco::info(&self.inner, Jid::from(room.clone()), None).await?;
        Ok(info.identities.first().and_then(|i| i.name.as_deref()).and_then(|n| clean_line(n, MAX_NAME_CHARS)))
    }

    /// Renames a room for everyone in it, as its owner: only the name in its configuration
    /// changes (`muc#roomconfig_roomname`). An empty name clears it.
    pub async fn rename_room(&self, room: &BareJid, name: &str) -> Result<()> {
        let name = clean_line(name, MAX_NAME_CHARS);
        let form = DataForm::new(
            DataFormType::Submit,
            "http://jabber.org/protocol/muc#roomconfig",
            vec![xmpp_parsers::data_forms::Field::text_single(
                "muc#roomconfig_roomname",
                name.as_deref().unwrap_or_default(),
            )],
        );
        self.inner.link.iq_set(Some(Jid::from(room.clone())), MucOwner { form: Some(form) }).await?;
        let key = room.to_string();
        self.inner
            .store
            .call(move |c| store::set_conversation_fields(c, &key, Some(name.as_deref()), None, None, None))
            .await?;
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(())
    }

    /// Leaves a room; the conversation and its history stay.
    pub async fn leave_room(&self, room: &BareJid) -> Result<()> {
        let nick = self.inner.rt().rooms.get(room).map(|r| r.nick.clone()).ok_or(XmppError::NotFound)?;
        let resource = ResourcePart::new(&nick).map_err(XmppError::from)?;
        self.inner.link.send(Presence::unavailable().with_to(room.with_resource(&resource))).await?;
        {
            let mut rt = self.inner.rt();
            rt.rooms.remove(room);
            rt.room_errors.remove(room);
        }
        let key = room.to_string();
        self.inner.store.call(move |c| store::set_conversation_fields(c, &key, None, None, None, Some(false))).await?;
        self.inner.emit(XmppEvent::RoomLeft { room: room.clone(), error: None });
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(())
    }

    /// Who's in a room now.
    pub fn occupants(&self, room: &BareJid) -> Vec<Occupant> {
        let rt = self.inner.rt();
        let mut occupants: Vec<Occupant> =
            rt.rooms.get(room).map(|r| r.occupants.values().cloned().collect()).unwrap_or_default();
        occupants.sort_by(|a, b| a.nick.cmp(&b.nick));
        occupants
    }

    pub async fn set_subject(&self, room: &BareJid, subject: &str) -> Result<()> {
        let subject = clean_line(subject, MAX_SUBJECT_CHARS).unwrap_or_default();
        let mut message = Message::new(Some(Jid::from(room.clone())));
        message.type_ = MessageType::Groupchat;
        message.id = Some(xmpp_parsers::message::Id(new_id()));
        message.subjects.insert(Lang::new(), subject);
        self.inner.link.send(message).await.map(|_| ())
    }

    /// Invites someone: a direct invitation (XEP-0249) to them, and with `mediated` also through
    /// the room, which grants membership in members-only rooms.
    pub async fn invite_to_room(
        &self,
        room: &BareJid,
        jid: &BareJid,
        reason: Option<&str>,
        mediated: bool,
    ) -> Result<()> {
        let reason = reason.and_then(|r| clean_line(r, MAX_SUBJECT_CHARS));
        if mediated {
            let mut invite = Message::new(Some(Jid::from(room.clone())));
            let user = MucUser {
                invite: Some(Invite { from: None, to: Some(Jid::from(jid.clone())), reason: reason.clone() }),
                ..MucUser::new()
            };
            invite.payloads.push(user.into());
            self.inner.link.send(invite).await?;
        }
        let password =
            self.inner.rt().rooms.get(room).and_then(|r| r.password.clone()).or_else(|| self.inner.room_password(room));
        let mut direct = Message::new(Some(Jid::from(jid.clone())));
        direct.payloads.push(DirectInvite { jid: Jid::from(room.clone()), password, reason }.into());
        self.inner.link.send(direct).await.map(|_| ())
    }

    /// Removes someone's message from a room, as a moderator (XEP-0425).
    pub async fn moderate(&self, message: MessageId, reason: Option<&str>) -> Result<()> {
        let record = self.message(message).await?.ok_or(XmppError::NotFound)?;
        let stanza_id = record.stanza_id.clone().ok_or(XmppError::NotFound)?;
        let moderate = Moderate {
            id: stanza_id,
            retract: RetractRequest,
            reason: reason.and_then(|r| clean_line(r, MAX_SUBJECT_CHARS)),
        };
        let element: Element = moderate.into();
        self.inner.link.iq_set(Some(Jid::from(record.conversation.to_bare())), element).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jid(text: &str) -> BareJid {
        BareJid::new(text).expect("jid")
    }

    #[test]
    fn only_a_group_service_vouches_for_the_inviter() {
        let room = jid("team@rooms.example.org");
        let claimed = jid("boss@example.org");
        assert_eq!(mediated_inviter(&room, claimed.clone(), true), claimed);
        assert_eq!(mediated_inviter(&room, claimed, false), room, "a forged invitation names its sender");
    }

    #[test]
    fn refused_nicknames_fall_back_to_ones_a_room_takes() {
        assert_eq!(nick_candidates("Maya", "maya", "ab12"), vec!["Maya", "maya", "maya-ab12"]);
        // Symbols newer than the nickname rules, and mixed directions, are refused as a whole.
        assert_eq!(nick_candidates("🦄 Sparkle Unicorn", "maya", "ab12"), vec!["Sparkle Unicorn", "maya", "maya-ab12"]);
        assert_eq!(nick_candidates("Sam سام", "maya", "ab12"), vec!["maya", "maya-ab12"]);
        let long = "a".repeat(110);
        let candidates = nick_candidates(&long, "maya", "ab12");
        assert_eq!(candidates[0], long);
        assert_eq!(candidates[1].chars().count(), MAX_FALLBACK_NICK_CHARS);
    }
}
