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
    limits::{MAX_NAME_CHARS, MAX_OCCUPANTS, MAX_SUBJECT_CHARS, clean_id, clean_line},
    models::{Availability, ConversationKind, MessageId, Occupant, XmppEvent},
    payloads::{DirectInvite, Moderate, MucOwner, NS_CONFERENCE, RetractRequest},
    store,
    util::{new_id, payload},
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
                        .map(|e| XmppError::from_stanza_error(&e))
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

fn fail_join(inner: &Inner, room: &BareJid, error: XmppError) {
    let mut rt = inner.rt();
    let waiter = rt.rooms.get_mut(room).and_then(|s| s.joining.take());
    if let Some(waiter) = waiter {
        rt.rooms.remove(room);
        let _ = waiter.send(Err(error));
    }
}

/// Invitations: direct (XEP-0249) from anyone not blocked, mediated only from the room.
/// Returns true when the message was one.
pub(crate) async fn handle_invite(inner: &Arc<Inner>, message: &mut Message) -> bool {
    let Some(from) = message.from.clone() else { return false };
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
        inner.emit(XmppEvent::RoomInvite {
            room,
            from: sender,
            reason: direct.reason.as_deref().and_then(|r| clean_line(r, MAX_SUBJECT_CHARS)),
            password: direct.password.clone(),
        });
        return true;
    }
    if let Some(user) = payload::<MucUser>(&message.payloads, "x", ns::MUC_USER) {
        let Some(invite) = user.invite else { return false };
        if from.resource().is_some() || from.node().is_none() {
            return true;
        }
        let Some(inviter) = invite.from.map(|j| j.to_bare()) else { return true };
        inner.emit(XmppEvent::RoomInvite {
            room: from.to_bare(),
            from: inviter,
            reason: invite.reason.as_deref().and_then(|r| clean_line(r, MAX_SUBJECT_CHARS)),
            password: None,
        });
        return true;
    }
    false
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
    inner.emit(XmppEvent::RoomJoined { room: room.clone() });
    inner.emit(XmppEvent::ConversationsChanged);
    if supports_mam {
        let inner = inner.clone();
        let room = room.clone();
        tokio::spawn(async move {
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

/// Rejoins every room we were in, and every bookmark set to autojoin, after a fresh session.
pub(crate) async fn rejoin_all(inner: &Arc<Inner>) {
    let Ok(conversations) = inner.store.call(|c| store::conversations(c, 0, 1000)).await else { return };
    let bookmarks = inner.store.call(store::bookmarks).await.unwrap_or_default();
    let default_nick = inner.me().node().map(|n| n.as_str().to_owned()).unwrap_or_else(|| "me".into());
    let mut rooms: Vec<(BareJid, String)> = conversations
        .into_iter()
        .filter(|c| c.kind == ConversationKind::Group && c.joined)
        .map(|c| (c.jid.to_bare(), c.nick.unwrap_or_else(|| default_nick.clone())))
        .collect();
    for bookmark in bookmarks.into_iter().filter(|b| b.autojoin) {
        if !rooms.iter().any(|(room, _)| *room == bookmark.room) {
            rooms.push((bookmark.room, bookmark.nick.unwrap_or_else(|| default_nick.clone())));
        }
    }
    for (room, nick) in rooms {
        let password = inner.rt().rooms.get(&room).and_then(|r| r.password.clone());
        inner.rt().rooms.remove(&room);
        if let Err(error) = join(inner, &room, &nick, password.as_deref(), None).await {
            tracing::info!(%room, %error, "couldn't rejoin a room");
            inner.emit(XmppEvent::RoomLeft { room, error: Some(error) });
        }
    }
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

    /// Joins a room with `nick`, then catches up on its archive.
    pub async fn join_room(&self, room: &BareJid, nick: &str, password: Option<&str>) -> Result<()> {
        join(&self.inner, room, nick, password, None).await.map(|_| ())
    }

    /// Creates a room (or joins it if it exists) and configures it. Returns true when it was
    /// newly created.
    pub async fn create_room(&self, room: &BareJid, nick: &str, options: RoomOptions) -> Result<bool> {
        join(&self.inner, room, nick, None, Some(&options)).await
    }

    /// Leaves a room; the conversation and its history stay.
    pub async fn leave_room(&self, room: &BareJid) -> Result<()> {
        let nick = self.inner.rt().rooms.get(room).map(|r| r.nick.clone()).ok_or(XmppError::NotFound)?;
        let resource = ResourcePart::new(&nick).map_err(XmppError::from)?;
        self.inner.link.send(Presence::unavailable().with_to(room.with_resource(&resource))).await?;
        self.inner.rt().rooms.remove(room);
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
