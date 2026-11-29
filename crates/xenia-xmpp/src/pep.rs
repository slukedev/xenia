//! Personal eventing (XEP-0163) and what lives there: bookmarks (XEP-0402), avatars
//! (XEP-0084, with XEP-0153 vCard photos as fallback), nicknames (XEP-0172, vCard4 XEP-0292),
//! OMEMO device lists (handed to [`crate::omemo`]), and generic access.

use std::{str::FromStr, sync::Arc};

use jid::{BareJid, Jid};
use minidom::Element;
use sha1::{Digest, Sha1};
use xmpp_parsers::{
    avatar::{Data as AvatarData, Info as AvatarInfo, Metadata as AvatarMetadata},
    bookmarks2::Conference,
    data_forms::{DataForm, DataFormType, Field},
    hashes::Sha1HexAttribute,
    message::Message,
    nick::Nick,
    ns,
    pubsub::{
        ItemId, NodeName,
        event::{Event, Payload as EventPayload},
        owner::{Owner, Payload as OwnerPayload},
        pubsub::{Item, Items, PubSub, Publish, PublishOptions, Retract},
    },
    stanza_error::DefinedCondition,
    vcard::{VCard, VCardQuery},
};

use crate::{
    XmppAccount,
    account::Inner,
    connection::IqFailure,
    error::{Result, XmppError},
    limits::{MAX_AVATAR_BYTES, MAX_NAME_CHARS, clean_line},
    models::{Avatar, Bookmark, XmppEvent},
    payloads::{NODE_VCARD4, VCard4},
    store,
    util::payload,
};

const NODE_BOOKMARKS: &str = "urn:xmpp:bookmarks:1";

/// Publish options for private data: only we can read it, every item is kept, and nothing is
/// pushed to us on login (XEP-0402 §3.1, XEP-0223).
pub(crate) const PRIVATE_NODE: &[(&str, &str)] = &[
    ("pubsub#persist_items", "true"),
    ("pubsub#max_items", "max"),
    ("pubsub#send_last_published_item", "never"),
    ("pubsub#access_model", "whitelist"),
];

fn options_form(form_type: &str, options: &[(&str, &str)]) -> DataForm {
    DataForm::new(
        DataFormType::Submit,
        form_type,
        options.iter().map(|(var, value)| Field::text_single(var, value)).collect(),
    )
}

fn is_precondition_failure(failure: &IqFailure) -> bool {
    match failure {
        IqFailure::Stanza(error) => {
            error.other.as_ref().is_some_and(|o| o.is("precondition-not-met", ns::PUBSUB_ERRORS))
                || error.defined_condition == DefinedCondition::Conflict
        }
        IqFailure::Local(_) => false,
    }
}

/// Publishes one item to one of our own PEP nodes. When the node exists with other settings
/// (`precondition-not-met`), it's reconfigured to `options` and the publish tried once more.
pub(crate) async fn publish(
    inner: &Inner,
    node: &str,
    id: Option<&str>,
    item: Element,
    options: &[(&str, &str)],
) -> Result<()> {
    let request = || PubSub::Publish {
        publish: Publish {
            node: NodeName(node.to_owned()),
            items: vec![Item { id: id.map(|i| ItemId(i.to_owned())), publisher: None, payload: Some(item.clone()) }],
        },
        publish_options: (!options.is_empty()).then(|| PublishOptions {
            form: Some(options_form("http://jabber.org/protocol/pubsub#publish-options", options)),
        }),
    };
    match inner.link.iq_set_raw(None, request()).await {
        Ok(_) => Ok(()),
        Err(failure) if is_precondition_failure(&failure) => {
            tracing::debug!(node, "node settings differ; configuring it");
            let configure = Owner {
                payload: OwnerPayload::Configure {
                    node: Some(NodeName(node.to_owned())),
                    form: Some(options_form("http://jabber.org/protocol/pubsub#node_config", options)),
                },
            };
            inner.link.iq_set(None, configure).await?;
            inner.link.iq_set(None, request()).await.map(|_| ())
        }
        Err(failure) => Err(failure.into_error()),
    }
}

/// Items of a PEP node of `jid` (ours when `None`).
pub(crate) async fn items(
    inner: &Inner,
    jid: Option<&BareJid>,
    node: &str,
    item_id: Option<&str>,
    max: Option<u32>,
) -> Result<Vec<(Option<String>, Element)>> {
    let request = PubSub::Items(Items {
        max_items: max,
        node: NodeName(node.to_owned()),
        subid: None,
        items: item_id
            .map(|id| vec![Item { id: Some(ItemId(id.to_owned())), publisher: None, payload: None }])
            .unwrap_or_default(),
    });
    let answer = inner.link.iq_get(jid.map(|j| Jid::from(j.clone())), request).await?;
    let Some(answer) = answer else { return Ok(Vec::new()) };
    match PubSub::try_from(answer) {
        Ok(PubSub::Items(items)) => {
            Ok(items.items.into_iter().filter_map(|i| Some((i.id.map(|id| id.0), i.payload?))).collect())
        }
        _ => Err(XmppError::other("invalid items answer")),
    }
}

pub(crate) async fn retract(inner: &Inner, node: &str, id: &str) -> Result<()> {
    let request = PubSub::Retract(Retract {
        node: NodeName(node.to_owned()),
        notify: true,
        items: vec![Item { id: Some(ItemId(id.to_owned())), publisher: None, payload: None }],
    });
    inner.link.iq_set(None, request).await.map(|_| ())
}

/// The longest room password kept.
const MAX_PASSWORD_CHARS: usize = 256;

fn bookmark_from(id: Option<&str>, payload: Element) -> Option<Bookmark> {
    let room = BareJid::new(id?).ok()?;
    room.node()?;
    // A nickname that isn't a valid one (written by another client) would drop the whole
    // bookmark; it's kept as text, and joining falls back from it.
    let raw_nick = payload.get_child("nick", ns::BOOKMARKS2).map(Element::text);
    let (conference, nick) = match Conference::try_from(payload.clone()) {
        Ok(conference) => {
            let nick = conference.nick.as_ref().map(|n| n.as_str().to_owned());
            (conference, nick)
        }
        Err(_) => {
            let mut payload = payload;
            payload.remove_child("nick", ns::BOOKMARKS2)?;
            (Conference::try_from(payload).ok()?, raw_nick)
        }
    };
    Some(Bookmark {
        room,
        name: conference.name.as_deref().and_then(|n| clean_line(n, MAX_NAME_CHARS)),
        nick: nick.as_deref().and_then(|n| clean_line(n, MAX_NAME_CHARS)),
        autojoin: conference.autojoin,
        password: conference.password.filter(|p| !p.is_empty() && p.chars().count() <= MAX_PASSWORD_CHARS),
    })
}

/// Bookmarks go to the database without their passwords, which go to the secret store.
fn keep_passwords(inner: &Inner, bookmarks: &mut [Bookmark]) {
    for bookmark in bookmarks {
        if let Some(password) = bookmark.password.take() {
            inner.save_room_password(&bookmark.room, &password);
        }
    }
}

pub(crate) async fn fetch_bookmarks(inner: &Inner) -> Result<()> {
    let found = match items(inner, None, NODE_BOOKMARKS, None, None).await {
        Ok(found) => found,
        // No node yet: no bookmarks.
        Err(XmppError::NotFound) => Vec::new(),
        Err(error) => return Err(error),
    };
    let mut bookmarks: Vec<Bookmark> =
        found.into_iter().take(1000).filter_map(|(id, el)| bookmark_from(id.as_deref(), el)).collect();
    keep_passwords(inner, &mut bookmarks);
    inner.store.call(move |c| store::bookmarks_replace(c, &bookmarks)).await?;
    inner.emit(XmppEvent::BookmarksChanged);
    inner.emit(XmppEvent::ConversationsChanged);
    Ok(())
}

fn sha1_hex(bytes: &[u8]) -> String {
    Sha1::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn avatar_path(inner: &Inner, hash: &str) -> Option<std::path::PathBuf> {
    // The hash names the file, so only accept what a SHA-1 hex digest looks like.
    let ok = hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    ok.then(|| inner.config.data_dir.join("avatars").join(hash.to_ascii_lowercase()))
}

async fn save_avatar(inner: &Inner, jid: &BareJid, hash: &str, mime: Option<String>, bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_AVATAR_BYTES || sha1_hex(bytes) != hash.to_ascii_lowercase() {
        return Err(XmppError::invalid("avatar doesn't match its hash"));
    }
    let path = avatar_path(inner, hash).ok_or_else(|| XmppError::invalid("bad avatar hash"))?;
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(|e| XmppError::Storage { message: e.to_string() })?;
    }
    tokio::fs::write(&path, bytes).await.map_err(|e| XmppError::Storage { message: e.to_string() })?;
    let (key, hash) = (jid.to_string(), hash.to_ascii_lowercase());
    let unused = inner.store.call(move |c| replace_avatar(c, &key, &hash, mime.as_deref())).await?;
    if let Some(path) = unused.as_deref().and_then(|old| avatar_path(inner, old)) {
        let _ = tokio::fs::remove_file(path).await;
    }
    inner.emit(XmppEvent::AvatarChanged { jid: jid.clone() });
    Ok(())
}

/// Saves someone's new avatar. Returns the hash of the picture it replaced when nobody shows it
/// any more, so its file can go: otherwise every change someone makes stays on disk.
fn replace_avatar(
    c: &rusqlite::Connection,
    jid: &str,
    hash: &str,
    mime: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    let old = store::avatar_get(c, jid)?.map(|(old, _)| old).filter(|old| old != hash);
    store::avatar_set(c, jid, hash, mime)?;
    let Some(old) = old else { return Ok(None) };
    let unused: bool = c.query_row("SELECT NOT EXISTS(SELECT 1 FROM avatars WHERE hash = ?1)", [&old], |r| r.get(0))?;
    Ok(unused.then_some(old))
}

/// Avatars are kept only for people who show up in Xenia: myself, my contacts and the people in
/// my groups. Anyone else could fill the disk by publishing pictures at us.
fn shows_avatar(c: &rusqlite::Connection, jid: &str, domain: &str, me: &str) -> rusqlite::Result<bool> {
    if jid == me {
        return Ok(true);
    }
    if store::is_blocked(c, jid, domain)? {
        return Ok(false);
    }
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM roster WHERE jid = ?1) OR EXISTS(SELECT 1 FROM occupant_jids WHERE jid = ?1)",
        [jid],
        |r| r.get(0),
    )
}

async fn may_show_avatar(inner: &Inner, jid: &BareJid) -> bool {
    let (key, domain, me) = (jid.to_string(), jid.domain().to_string(), inner.me().to_string());
    inner.store.call(move |c| shows_avatar(c, &key, &domain, &me)).await.unwrap_or(false)
}

/// Someone (or we) removed their avatar: it goes from the database and its file from disk.
async fn forget_avatar(inner: &Inner, jid: &BareJid) {
    let key = jid.to_string();
    match inner.store.call(move |c| store::avatar_remove(c, &key)).await {
        Ok(Some(hash)) => {
            if let Some(path) = avatar_path(inner, &hash) {
                let _ = tokio::fs::remove_file(path).await;
            }
        }
        Ok(None) => {}
        Err(error) => tracing::debug!(%error, "couldn't forget an avatar"),
    }
    inner.emit(XmppEvent::AvatarChanged { jid: jid.clone() });
}

async fn known_avatar(inner: &Inner, jid: &BareJid) -> Option<String> {
    let key = jid.to_string();
    inner.store.call(move |c| store::avatar_get(c, &key)).await.ok().flatten().map(|(hash, _)| hash)
}

async fn fetch_pep_avatar(inner: &Inner, jid: &BareJid, info: &AvatarInfo) -> Result<()> {
    let hash = info.id.to_hex();
    if known_avatar(inner, jid).await.as_deref() == Some(hash.as_str()) {
        return Ok(());
    }
    if info.bytes as usize > MAX_AVATAR_BYTES {
        return Err(XmppError::TooLarge { max_bytes: Some(MAX_AVATAR_BYTES as u64) });
    }
    let found = items(inner, Some(jid), ns::AVATAR_DATA, Some(&hash), None).await?;
    let data = found
        .into_iter()
        .find(|(id, _)| id.as_deref() == Some(hash.as_str()))
        .and_then(|(_, el)| AvatarData::try_from(el).ok())
        .ok_or(XmppError::NotFound)?;
    save_avatar(inner, jid, &hash, Some(info.type_.clone()), &data.data).await
}

/// A vCard photo hash seen in presence (XEP-0153): fetch the vCard if it's new to us.
pub(crate) fn avatar_hint(inner: &Arc<Inner>, jid: &BareJid, hash: &str) {
    let inner = inner.clone();
    let jid = jid.clone();
    let hash = hash.to_ascii_lowercase();
    inner.spawner().spawn(async move {
        if !may_show_avatar(&inner, &jid).await || known_avatar(&inner, &jid).await.as_deref() == Some(hash.as_str()) {
            return;
        }
        let answer = inner.link.iq_get(Some(Jid::from(jid.clone())), VCardQuery).await;
        let Ok(Some(answer)) = answer else { return };
        let Some(photo) = VCard::try_from(answer).ok().and_then(|v| v.photo) else { return };
        if let Err(error) = save_avatar(&inner, &jid, &hash, Some(photo.type_.data), &photo.binval.data).await {
            tracing::debug!(%error, "vCard avatar refused");
        }
    });
}

async fn set_nickname(inner: &Inner, jid: &BareJid, nickname: Option<String>) {
    let key = jid.to_string();
    if inner.store.call(move |c| store::set_profile(c, &key, Some(nickname.as_deref()), None)).await.unwrap_or(false) {
        inner.emit(XmppEvent::RosterChanged);
    }
}

/// A PEP notification.
pub(crate) async fn handle_event(inner: &Arc<Inner>, message: &Message) {
    let from = match &message.from {
        None => inner.me().clone(),
        Some(from) if from.resource().is_none() => from.to_bare(),
        // Events come from an account's bare address, never a device.
        Some(_) => return,
    };
    let Some(event) = payload::<Event>(&message.payloads, "event", ns::PUBSUB_EVENT) else { return };
    let EventPayload::Items { node, published, retracted } = event.payload else { return };
    let own = from == *inner.me();
    match node.0.as_str() {
        NODE_BOOKMARKS if own => {
            let mut added: Vec<Bookmark> = published
                .into_iter()
                .filter_map(|i| bookmark_from(i.id.as_ref().map(|id| id.0.as_str()), i.payload?))
                .collect();
            keep_passwords(inner, &mut added);
            let removed: Vec<String> = retracted.into_iter().map(|id| id.0).collect();
            let result = inner
                .store
                .transaction(move |c| {
                    for bookmark in &added {
                        store::bookmark_upsert(c, bookmark)?;
                    }
                    for room in &removed {
                        store::bookmark_remove(c, room)?;
                    }
                    Ok(())
                })
                .await;
            if result.is_ok() {
                inner.emit(XmppEvent::BookmarksChanged);
                inner.emit(XmppEvent::ConversationsChanged);
            }
        }
        node if node == ns::AVATAR_METADATA => {
            let Some(metadata) = published.into_iter().find_map(|i| AvatarMetadata::try_from(i.payload?).ok()) else {
                return;
            };
            if !may_show_avatar(inner, &from).await {
                return;
            }
            match metadata.infos.into_iter().find(|i| i.url.is_none()) {
                Some(info) => {
                    let inner = inner.clone();
                    inner.spawner().spawn(async move {
                        if let Err(error) = fetch_pep_avatar(&inner, &from, &info).await {
                            tracing::debug!(%error, "avatar fetch failed");
                        }
                    });
                }
                // Empty metadata: they removed their avatar.
                None => forget_avatar(inner, &from).await,
            }
        }
        node if node == ns::NICK => {
            let nick = published
                .into_iter()
                .find_map(|i| Nick::try_from(i.payload?).ok())
                .and_then(|n| clean_line(&n.0, MAX_NAME_CHARS));
            set_nickname(inner, &from, nick).await;
        }
        NODE_VCARD4 => {
            let card = published.into_iter().find_map(|i| VCard4::try_from(i.payload?).ok());
            if let Some(name) = card.as_ref().and_then(|c| c.display_name()).and_then(|n| clean_line(n, MAX_NAME_CHARS))
            {
                set_nickname(inner, &from, Some(name)).await;
            }
        }
        crate::displayed::NODE_DISPLAYED if own => crate::displayed::on_event(inner, published).await,
        crate::marks::NODE_MARKS if own => {
            crate::marks::on_event(inner, published, retracted.into_iter().map(|id| id.0).collect()).await;
        }
        node if let Some(version) = crate::omemo::list_version(node) => {
            let items = published.into_iter().filter_map(|i| Some((i.id.map(|id| id.0), i.payload?))).collect();
            crate::omemo::on_device_list_event(inner, &from, version, items).await;
        }
        _ => {}
    }
}

impl XmppAccount {
    /// Saved rooms, with their passwords from the secret store.
    pub async fn bookmarks(&self) -> Result<Vec<Bookmark>> {
        let mut bookmarks = self.inner.store.call(store::bookmarks).await?;
        for bookmark in &mut bookmarks {
            bookmark.password = self.inner.room_password(&bookmark.room);
        }
        Ok(bookmarks)
    }

    /// Saves (or updates) a room bookmark on the server, privately (XEP-0402), with the room's
    /// password when there is one.
    pub async fn set_bookmark(&self, bookmark: &Bookmark) -> Result<()> {
        if bookmark.room.node().is_none() {
            return Err(XmppError::invalid("a room address has a name before the @"));
        }
        let password =
            bookmark.password.clone().filter(|p| !p.is_empty()).or_else(|| self.inner.room_password(&bookmark.room));
        let conference = Conference {
            autojoin: bookmark.autojoin,
            name: bookmark.name.as_deref().and_then(|n| clean_line(n, MAX_NAME_CHARS)),
            nick: bookmark.nick.as_deref().and_then(|n| jid::ResourcePart::new(n).ok()).map(|n| n.into_owned()),
            password: password.clone(),
            extensions: None,
        };
        publish(&self.inner, NODE_BOOKMARKS, Some(bookmark.room.as_str()), conference.into(), PRIVATE_NODE).await?;
        if let Some(password) = &password {
            self.inner.save_room_password(&bookmark.room, password);
        }
        let saved = Bookmark { password: None, ..bookmark.clone() };
        self.inner.store.call(move |c| store::bookmark_upsert(c, &saved)).await?;
        self.inner.emit(XmppEvent::BookmarksChanged);
        Ok(())
    }

    pub async fn remove_bookmark(&self, room: &BareJid) -> Result<()> {
        retract(&self.inner, NODE_BOOKMARKS, room.as_str()).await?;
        let key = room.to_string();
        self.inner.store.call(move |c| store::bookmark_remove(c, &key)).await?;
        self.inner.emit(XmppEvent::BookmarksChanged);
        Ok(())
    }

    /// The cached avatar of `jid` (ours included), if any.
    pub async fn avatar(&self, jid: &BareJid) -> Result<Option<Avatar>> {
        let key = jid.to_string();
        let Some((hash, mime)) = self.inner.store.call(move |c| store::avatar_get(c, &key)).await? else {
            return Ok(None);
        };
        let Some(path) = avatar_path(&self.inner, &hash) else { return Ok(None) };
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(Some(Avatar { hash, mime, bytes })),
            Err(_) => Ok(None),
        }
    }

    /// Publishes our avatar (XEP-0084): the image, then the metadata pointing at it.
    pub async fn set_avatar(&self, bytes: &[u8], mime: &str) -> Result<()> {
        if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
            return Err(XmppError::TooLarge { max_bytes: Some(MAX_AVATAR_BYTES as u64) });
        }
        let hash = sha1_hex(bytes);
        let id = Sha1HexAttribute::from_str(&hash).map_err(XmppError::other)?;
        publish(&self.inner, ns::AVATAR_DATA, Some(&hash), AvatarData { data: bytes.to_vec() }.into(), &[]).await?;
        let info =
            AvatarInfo { bytes: bytes.len() as u32, width: None, height: None, id, type_: mime.to_owned(), url: None };
        publish(&self.inner, ns::AVATAR_METADATA, Some(&hash), AvatarMetadata { infos: vec![info] }.into(), &[])
            .await?;
        save_avatar(&self.inner, self.jid(), &hash, Some(mime.to_owned()), bytes).await
    }

    /// Removes our avatar: empty metadata (XEP-0084 §4.5), which contacts take as no avatar,
    /// and the photo out of our vCard (XEP-0153) for clients that read it there. The rest of
    /// the vCard is saved back as it was.
    pub async fn remove_avatar(&self) -> Result<()> {
        publish(&self.inner, ns::AVATAR_METADATA, None, AvatarMetadata { infos: Vec::new() }.into(), &[]).await?;
        match self.inner.link.iq_get(None, VCardQuery).await {
            Ok(Some(mut card)) if card.is("vCard", ns::VCARD) => {
                if card.remove_child("PHOTO", ns::VCARD).is_some() {
                    self.inner.link.iq_set(None, card).await?;
                }
            }
            Ok(_) | Err(XmppError::NotFound) => {}
            Err(error) => return Err(error),
        }
        forget_avatar(&self.inner, self.jid()).await;
        Ok(())
    }

    /// Publishes our nickname (XEP-0172), which contacts show when they haven't named us.
    pub async fn set_nickname(&self, nickname: &str) -> Result<()> {
        let nickname = clean_line(nickname, MAX_NAME_CHARS).ok_or_else(|| XmppError::invalid("empty nickname"))?;
        publish(&self.inner, ns::NICK, Some("current"), Nick(nickname).into(), &[]).await
    }

    /// Someone's published nickname, asked fresh: XEP-0172, then their vCard4.
    pub async fn fetch_nickname(&self, jid: &BareJid) -> Result<Option<String>> {
        if let Ok(found) = items(&self.inner, Some(jid), ns::NICK, None, Some(1)).await
            && let Some(nick) = found.into_iter().find_map(|(_, el)| Nick::try_from(el).ok())
        {
            return Ok(clean_line(&nick.0, MAX_NAME_CHARS));
        }
        let card = items(&self.inner, Some(jid), NODE_VCARD4, None, Some(1)).await.unwrap_or_default();
        Ok(card
            .into_iter()
            .find_map(|(_, el)| VCard4::try_from(el).ok())
            .and_then(|c| c.display_name().and_then(|n| clean_line(n, MAX_NAME_CHARS))))
    }

    /// Publishes an item to one of our PEP nodes, configuring the node to `options` when it
    /// disagrees.
    pub async fn pep_publish(
        &self,
        node: &str,
        item_id: Option<&str>,
        payload: Element,
        options: &[(&str, &str)],
    ) -> Result<()> {
        publish(&self.inner, node, item_id, payload, options).await
    }

    /// Reads items of a PEP node of `jid` (ours when `None`).
    pub async fn pep_items(
        &self,
        jid: Option<&BareJid>,
        node: &str,
        item_id: Option<&str>,
    ) -> Result<Vec<(Option<String>, Element)>> {
        items(&self.inner, jid, node, item_id, None).await
    }

    pub async fn pep_retract(&self, node: &str, item_id: &str) -> Result<()> {
        retract(&self.inner, node, item_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bookmarks_need_a_room_address() {
        let conference: Element =
            Conference { autojoin: true, name: Some("Team".into()), nick: None, password: None, extensions: None }
                .into();
        assert!(bookmark_from(Some("team@rooms.example.org"), conference.clone()).is_some_and(|b| b.autojoin));
        let locked: Element =
            Conference { autojoin: false, name: None, nick: None, password: Some("hunter2".into()), extensions: None }
                .into();
        assert_eq!(
            bookmark_from(Some("team@rooms.example.org"), locked).and_then(|b| b.password).as_deref(),
            Some("hunter2")
        );
        assert!(bookmark_from(Some("rooms.example.org"), conference.clone()).is_none());
        assert!(bookmark_from(None, conference).is_none());
    }

    #[test]
    fn a_bookmark_with_a_nickname_no_room_takes_is_kept() {
        let xml = "<conference xmlns='urn:xmpp:bookmarks:1' autojoin='true' name='Team'>\
                   <nick>🦄 Sparkle Unicorn</nick></conference>";
        let bookmark = bookmark_from(Some("team@rooms.example.org"), xml.parse().expect("xml")).expect("kept");
        assert!(bookmark.autojoin);
        assert_eq!(bookmark.nick.as_deref(), Some("🦄 Sparkle Unicorn"));
    }

    fn db() -> rusqlite::Connection {
        let mut c = rusqlite::Connection::open_in_memory().expect("opens");
        store::schema::open(&mut c).expect("schema");
        c
    }

    #[test]
    fn a_replaced_avatar_frees_its_picture_unless_someone_else_shows_it() {
        let c = db();
        assert_eq!(replace_avatar(&c, "ann@example.org", "aa", None).expect("saved"), None);
        assert_eq!(replace_avatar(&c, "ann@example.org", "bb", None).expect("saved").as_deref(), Some("aa"));
        replace_avatar(&c, "bob@example.org", "bb", None).expect("saved");
        assert_eq!(replace_avatar(&c, "ann@example.org", "cc", None).expect("saved"), None, "bob still shows bb");
        assert_eq!(replace_avatar(&c, "ann@example.org", "cc", None).expect("saved"), None, "same picture again");
    }

    #[test]
    fn only_people_shown_in_xenia_get_avatars() {
        let c = db();
        c.execute("INSERT INTO roster (jid) VALUES ('ann@example.org')", []).expect("contact");
        c.execute("INSERT INTO occupant_jids (room, occupant_id, jid) VALUES ('team@rooms.example.org', 'x', 'cat@example.org')", [])
            .expect("occupant");
        c.execute("INSERT INTO roster (jid) VALUES ('eve@spam.example')", []).expect("contact");
        c.execute("INSERT INTO blocklist (jid) VALUES ('spam.example')", []).expect("blocked");
        let me = "me@example.org";
        let shows = |jid: &str| shows_avatar(&c, jid, jid.split('@').nth(1).unwrap_or(jid), me).expect("reads");
        assert!(shows(me));
        assert!(shows("ann@example.org"));
        assert!(shows("cat@example.org"));
        assert!(!shows("stranger@example.org"));
        assert!(!shows("eve@spam.example"), "blocked domain");
    }

    #[test]
    fn hashes_are_lowercase_hex() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }
}
