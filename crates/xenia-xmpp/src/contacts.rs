//! Roster (RFC 6121, with versioning), presence, subscription requests and blocking (XEP-0191).

use std::sync::Arc;

use jid::{BareJid, Jid};
use minidom::Element;
use xmpp_parsers::{
    blocking::{Block, BlocklistRequest, BlocklistResult, Unblock},
    nick::Nick,
    ns,
    presence::{Presence, Show, Type as PresenceType},
    roster::{self, Group, Roster},
    vcard_update::VCardUpdate,
};

use crate::{
    XmppAccount,
    account::{Inner, ResourcePresence},
    error::{Result, XmppError},
    limits::{MAX_GROUPS, MAX_NAME_CHARS, MAX_ROSTER_ITEMS, MAX_SUBJECT_CHARS, clean_line},
    models::{Availability, Contact, PresenceInfo, Subscription, SubscriptionRequest, XmppEvent},
    store::{self, RosterRow},
    util::{now_ms, payload},
};

const NS_ROSTER_VER: &str = "urn:xmpp:features:rosterver";

fn row_from_item(item: &roster::Item) -> Option<RosterRow> {
    let subscription = match item.subscription {
        roster::Subscription::None => Subscription::None,
        roster::Subscription::To => Subscription::To,
        roster::Subscription::From => Subscription::From,
        roster::Subscription::Both => Subscription::Both,
        roster::Subscription::Remove => return None,
    };
    let mut groups: Vec<String> = item.groups.iter().filter_map(|g| clean_line(&g.0, MAX_NAME_CHARS)).collect();
    groups.sort();
    groups.dedup();
    groups.truncate(MAX_GROUPS);
    Some(RosterRow {
        jid: item.jid.to_string(),
        name: item.name.as_deref().and_then(|n| clean_line(n, MAX_NAME_CHARS)),
        subscription,
        ask: item.ask == roster::Ask::Subscribe,
        groups,
        nickname: None,
        avatar_hash: None,
    })
}

pub(crate) async fn fetch_roster(inner: &Inner) -> Result<()> {
    let versioned = inner.rt().server.features.iter().any(|f| f == NS_ROSTER_VER);
    let ver = if versioned { inner.store.call(|c| store::meta_get(c, "roster_ver")).await? } else { None };
    // An empty `ver` asks for versioning from scratch (RFC 6121 §2.6.2).
    let query = Roster { ver: if versioned { Some(ver.unwrap_or_default()) } else { None }, items: Vec::new() };
    let answer = inner.link.iq_get(None, query).await?;
    let Some(answer) = answer else {
        // Unchanged since our version: pushes will follow if anything changed.
        return Ok(());
    };
    let roster = Roster::try_from(answer).map_err(|_| XmppError::other("invalid roster"))?;
    let rows: Vec<RosterRow> = roster.items.iter().take(MAX_ROSTER_ITEMS).filter_map(row_from_item).collect();
    let ver = roster.ver.clone();
    inner
        .store
        .transaction(move |c| {
            store::roster_replace(c, &rows)?;
            store::meta_set(c, "roster_ver", ver.as_deref())
        })
        .await?;
    inner.emit(XmppEvent::RosterChanged);
    inner.emit(XmppEvent::ConversationsChanged);
    Ok(())
}

pub(crate) async fn apply_roster_push(inner: &Inner, payload: Element) {
    let Ok(roster) = Roster::try_from(payload) else { return };
    // A push carries exactly one item (RFC 6121 §2.1.6).
    let Some(item) = roster.items.first().cloned() else { return };
    let ver = roster.ver.clone();
    let jid = item.jid.to_string();
    let row = row_from_item(&item);
    let result = inner
        .store
        .transaction(move |c| {
            match &row {
                Some(row) => store::roster_upsert(c, row)?,
                None => store::roster_remove(c, &jid)?,
            }
            if ver.is_some() {
                store::meta_set(c, "roster_ver", ver.as_deref())?;
            }
            Ok(())
        })
        .await;
    if result.is_ok() {
        inner.emit(XmppEvent::RosterChanged);
        inner.emit(XmppEvent::ConversationsChanged);
    }
}

fn availability_of(presence: &Presence) -> Availability {
    match presence.show {
        None => Availability::Available,
        Some(Show::Chat) => Availability::Chatty,
        Some(Show::Away) => Availability::Away,
        Some(Show::Xa) => Availability::ExtendedAway,
        Some(Show::Dnd) => Availability::DoNotDisturb,
    }
}

fn rank(a: Availability) -> u8 {
    match a {
        Availability::Chatty => 5,
        Availability::Available => 4,
        Availability::Away => 3,
        Availability::DoNotDisturb => 2,
        Availability::ExtendedAway => 1,
        Availability::Offline => 0,
    }
}

pub(crate) fn presence_info(inner: &Inner, jid: &BareJid) -> PresenceInfo {
    let rt = inner.rt();
    let Some(resources) = rt.presence.get(jid) else {
        return PresenceInfo { availability: Availability::Offline, status: None, devices: 0 };
    };
    let best = resources.values().max_by_key(|p| (p.priority, rank(p.availability)));
    PresenceInfo {
        availability: best.map_or(Availability::Offline, |p| p.availability),
        status: best.and_then(|p| p.status.clone()),
        devices: resources.len() as u32,
    }
}

pub(crate) fn send_own_presence(inner: &Inner) {
    let (availability, status) = inner.rt().own_availability.clone().unwrap_or((Availability::Available, None));
    let mut presence = Presence::available();
    presence.show = match availability {
        Availability::Away => Some(Show::Away),
        Availability::ExtendedAway => Some(Show::Xa),
        Availability::DoNotDisturb => Some(Show::Dnd),
        Availability::Chatty => Some(Show::Chat),
        Availability::Available | Availability::Offline => None,
    };
    if let Some(status) = status {
        presence.set_status("", status);
    }
    presence.payloads.extend(crate::disco::caps_elements(inner));
    inner.link.send_now(presence);
}

pub(crate) async fn handle_presence(inner: &Arc<Inner>, presence: Presence) {
    let Some(from) = presence.from.clone() else { return };
    let bare = from.to_bare();
    if inner.rt().rooms.contains_key(&bare) {
        crate::muc::handle_presence(inner, presence).await;
        return;
    }
    let me = inner.me().clone();
    let jid = bare.to_string();
    let domain = bare.domain().to_string();
    if bare != me && inner.store.call(move |c| store::is_blocked(c, &jid, &domain)).await.unwrap_or(false) {
        return;
    }
    match presence.type_ {
        PresenceType::Subscribe => on_subscribe(inner, &bare, &presence).await,
        PresenceType::Subscribed | PresenceType::Unsubscribed | PresenceType::Unsubscribe => {
            inner.emit(XmppEvent::RosterChanged);
        }
        PresenceType::None | PresenceType::Unavailable => {
            let Some(resource) = from.resource().map(|r| r.as_str().to_owned()) else { return };
            let (jid, mine) = (bare.to_string(), me.to_string());
            if !inner.store.call(move |c| keeps_presence(c, &jid, &mine)).await.unwrap_or(false) {
                return;
            }
            {
                let mut rt = inner.rt();
                let entry = rt.presence.entry(bare.clone()).or_default();
                if presence.type_ == PresenceType::Unavailable {
                    entry.remove(&resource);
                } else if entry.len() < 64 || entry.contains_key(&resource) {
                    let status = presence.statuses.values().next().and_then(|s| clean_line(s, MAX_SUBJECT_CHARS));
                    entry.insert(
                        resource,
                        ResourcePresence {
                            availability: availability_of(&presence),
                            status,
                            priority: presence.priority.0,
                            caps: crate::caps::CapsRef::from_presence(&presence),
                        },
                    );
                }
                if entry.is_empty() {
                    rt.presence.remove(&bare);
                }
            }
            inner.emit(XmppEvent::PresenceChanged { jid: bare.clone(), presence: presence_info(inner, &bare) });
            if let Some(update) = payload::<VCardUpdate>(&presence.payloads, "x", ns::VCARD_UPDATE)
                && let Some(hash) = update.photo.and_then(|p| p.data)
            {
                let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
                crate::pep::avatar_hint(inner, &bare, &hex);
            }
        }
        _ => {}
    }
}

/// Presence is kept for myself and my contacts only: anyone can send it, and every sender
/// would otherwise take memory for as long as the connection lasts.
fn keeps_presence(c: &rusqlite::Connection, jid: &str, me: &str) -> rusqlite::Result<bool> {
    Ok(jid == me || store::roster_subscription(c, jid)?.is_some())
}

async fn on_subscribe(inner: &Inner, from: &BareJid, presence: &Presence) {
    let jid = from.to_string();
    let subscription = inner.store.call(move |c| store::roster_subscription(c, &jid)).await.ok().flatten();
    if subscription.is_some_and(Subscription::shares_ours) {
        // Already approved (or pre-approved): confirm without asking again.
        inner.link.send_now(Presence::subscribed().with_to(from.clone()));
        return;
    }
    let nickname = payload::<Nick>(&presence.payloads, "nick", ns::NICK).and_then(|n| clean_line(&n.0, MAX_NAME_CHARS));
    let request = SubscriptionRequest { from: from.clone(), nickname, received_ms: now_ms() };
    let saved = request.clone();
    if inner.store.call(move |c| store::request_add(c, &saved)).await.is_ok() {
        inner.emit(XmppEvent::SubscriptionRequest(request));
    }
}

pub(crate) async fn fetch_blocklist(inner: &Inner) -> Result<()> {
    if !inner.rt().server.features.iter().any(|f| f == ns::BLOCKING) {
        return Ok(());
    }
    let answer = inner.link.iq_get(None, BlocklistRequest).await?;
    let Some(answer) = answer else { return Ok(()) };
    let list = BlocklistResult::try_from(answer).map_err(|_| XmppError::other("invalid blocklist"))?;
    let jids: Vec<String> = list.items.iter().take(MAX_ROSTER_ITEMS).map(|j| j.to_bare().to_string()).collect();
    inner.store.call(move |c| store::blocklist_replace(c, &jids)).await?;
    inner.emit(XmppEvent::BlocklistChanged);
    Ok(())
}

pub(crate) async fn apply_blocklist_push(inner: &Inner, payload: Element) {
    let (jids, blocked) = if let Ok(block) = Block::try_from(payload.clone()) {
        (block.items, true)
    } else if let Ok(unblock) = Unblock::try_from(payload) {
        (unblock.items, false)
    } else {
        return;
    };
    let jids: Vec<String> = jids.iter().take(MAX_ROSTER_ITEMS).map(|j| j.to_bare().to_string()).collect();
    let result = if !blocked && jids.is_empty() {
        // An empty unblock clears the list.
        inner.store.call(|c| store::blocklist_replace(c, &[])).await
    } else {
        inner.store.call(move |c| store::blocklist_change(c, &jids, blocked)).await
    };
    if result.is_ok() {
        inner.emit(XmppEvent::BlocklistChanged);
    }
}

fn contact_from_row(inner: &Inner, row: RosterRow) -> Option<Contact> {
    let jid = BareJid::new(&row.jid).ok()?;
    let presence = presence_info(inner, &jid);
    Some(Contact {
        jid,
        name: row.name,
        subscription: row.subscription,
        pending_out: row.ask,
        groups: row.groups,
        nickname: row.nickname,
        avatar_hash: row.avatar_hash,
        presence,
    })
}

fn check_contact_jid(jid: &BareJid) -> Result<()> {
    if jid.domain().as_str().is_empty() {
        return Err(XmppError::invalid("invalid address"));
    }
    Ok(())
}

impl XmppAccount {
    /// Every contact, with their presence.
    pub async fn roster(&self) -> Result<Vec<Contact>> {
        let rows = self.inner.store.call(store::roster_list).await?;
        Ok(rows.into_iter().filter_map(|row| contact_from_row(&self.inner, row)).collect())
    }

    pub async fn contact(&self, jid: &BareJid) -> Result<Option<Contact>> {
        let key = jid.to_string();
        let row = self.inner.store.call(move |c| store::roster_get(c, &key)).await?;
        Ok(row.and_then(|row| contact_from_row(&self.inner, row)))
    }

    /// Someone's presence, folded over their devices.
    pub fn presence(&self, jid: &BareJid) -> PresenceInfo {
        presence_info(&self.inner, jid)
    }

    /// Adds a contact and asks to see their presence. Accepting their own request at the same
    /// time is [`accept_subscription`](Self::accept_subscription).
    pub async fn add_contact(&self, jid: &BareJid, name: Option<&str>) -> Result<()> {
        check_contact_jid(jid)?;
        if jid == self.jid() {
            return Err(XmppError::invalid("that's this account"));
        }
        let item = roster::Item {
            jid: jid.clone(),
            name: name.and_then(|n| clean_line(n, MAX_NAME_CHARS)),
            subscription: roster::Subscription::None,
            ask: roster::Ask::None,
            groups: Vec::new(),
            approved: None,
        };
        self.inner.link.iq_set(None, Roster { ver: None, items: vec![item] }).await?;
        self.inner.link.send(Presence::subscribe().with_to(jid.clone())).await?;
        Ok(())
    }

    /// Renames a contact in the roster; `None` clears the name.
    pub async fn rename_contact(&self, jid: &BareJid, name: Option<&str>) -> Result<()> {
        let current = self.contact(jid).await?.ok_or(XmppError::NotFound)?;
        let item = roster::Item {
            jid: jid.clone(),
            name: name.and_then(|n| clean_line(n, MAX_NAME_CHARS)),
            subscription: roster::Subscription::None,
            ask: roster::Ask::None,
            groups: current.groups.into_iter().map(Group).collect(),
            approved: None,
        };
        self.inner.link.iq_set(None, Roster { ver: None, items: vec![item] }).await.map(|_| ())
    }

    /// Removes a contact; both subscriptions end.
    pub async fn remove_contact(&self, jid: &BareJid) -> Result<()> {
        let item = roster::Item {
            jid: jid.clone(),
            name: None,
            subscription: roster::Subscription::Remove,
            ask: roster::Ask::None,
            groups: Vec::new(),
            approved: None,
        };
        self.inner.link.iq_set(None, Roster { ver: None, items: vec![item] }).await.map(|_| ())
    }

    /// People asking to see our presence.
    pub async fn subscription_requests(&self) -> Result<Vec<SubscriptionRequest>> {
        self.inner.store.call(store::requests).await
    }

    /// Lets `jid` see our presence and, if we don't see theirs yet, asks for it back.
    pub async fn accept_subscription(&self, jid: &BareJid) -> Result<()> {
        self.inner.link.send(Presence::subscribed().with_to(jid.clone())).await?;
        let sees_theirs =
            self.contact(jid).await?.is_some_and(|c| matches!(c.subscription, Subscription::To | Subscription::Both));
        if !sees_theirs {
            self.inner.link.send(Presence::subscribe().with_to(jid.clone())).await?;
        }
        let key = jid.to_string();
        self.inner.store.call(move |c| store::request_remove(c, &key)).await?;
        self.inner.emit(XmppEvent::RosterChanged);
        Ok(())
    }

    pub async fn deny_subscription(&self, jid: &BareJid) -> Result<()> {
        self.inner.link.send(Presence::new(PresenceType::Unsubscribed).with_to(jid.clone())).await?;
        let key = jid.to_string();
        self.inner.store.call(move |c| store::request_remove(c, &key)).await?;
        Ok(())
    }

    /// Blocks an address or a whole domain (XEP-0191).
    pub async fn block(&self, jid: &BareJid) -> Result<()> {
        self.inner.link.iq_set(None, Block { items: vec![Jid::from(jid.clone())] }).await?;
        let key = vec![jid.to_string()];
        self.inner.store.call(move |c| store::blocklist_change(c, &key, true)).await?;
        let key = jid.to_string();
        self.inner.store.call(move |c| store::request_remove(c, &key)).await?;
        self.inner.emit(XmppEvent::BlocklistChanged);
        Ok(())
    }

    pub async fn unblock(&self, jid: &BareJid) -> Result<()> {
        self.inner.link.iq_set(None, Unblock { items: vec![Jid::from(jid.clone())] }).await?;
        let key = vec![jid.to_string()];
        self.inner.store.call(move |c| store::blocklist_change(c, &key, false)).await?;
        self.inner.emit(XmppEvent::BlocklistChanged);
        Ok(())
    }

    pub async fn blocklist(&self) -> Result<Vec<String>> {
        self.inner.store.call(store::blocklist).await
    }

    /// Our availability and status message, sent now and after every reconnect.
    pub fn set_presence(&self, availability: Availability, status: Option<&str>) {
        let status = status.and_then(|s| clean_line(s, MAX_SUBJECT_CHARS));
        self.inner.rt().own_availability = Some((availability, status));
        if self.inner.link.state().is_connected() {
            send_own_presence(&self.inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_is_kept_for_me_and_my_contacts_only() {
        let mut c = rusqlite::Connection::open_in_memory().expect("opens");
        store::schema::open(&mut c).expect("schema");
        c.execute("INSERT INTO roster (jid) VALUES ('ann@example.org')", []).expect("contact");
        let me = "me@example.org";
        assert!(keeps_presence(&c, me, me).expect("reads"));
        assert!(keeps_presence(&c, "ann@example.org", me).expect("reads"));
        assert!(!keeps_presence(&c, "stranger@example.org", me).expect("reads"));
    }
}
