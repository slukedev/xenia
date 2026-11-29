//! Message archives (XEP-0313, `urn:xmpp:mam:2`): catching up after a connect or join, and
//! paging back through history. Results are only accepted from the archive queried (see
//! `Link::route_mam`), and pages are at most [`MAX_MAM_PAGE`].

use std::sync::Arc;

use jid::{BareJid, Jid};
use xmpp_parsers::{
    data_forms::{DataForm, DataFormType, Field},
    mam::{Fin, Query, QueryId},
    ns,
    rsm::SetQuery,
};

use crate::{
    XmppAccount,
    account::Inner,
    chat::{Effects, Origin, emit_effects, process},
    error::{Result, XmppError},
    limits::{
        ARCHIVE_PROBE_CONCURRENCY, BACKFILL_CONVERSATIONS, MAX_ARCHIVE_PROBES, MAX_MAM_PAGE, MAX_MAM_PAGES, clean_body,
        clean_id,
    },
    models::{ArchiveHit, ArchiveSearchPage, ConversationKind, Subscription, XmppEvent},
    payloads::NS_MAM_EXTENDED,
    store,
    util::new_id,
};

/// Where in an archive a page starts.
#[derive(Debug, Clone)]
pub(crate) enum Position {
    /// The newest page.
    Latest,
    After(String),
    Before(String),
}

/// One page's outcome.
#[derive(Debug, Default)]
pub(crate) struct Page {
    pub first: Option<String>,
    pub last: Option<String>,
    pub complete: bool,
    pub added: usize,
}

fn build_query(query_id: &str, with: Option<&Jid>, position: &Position, extended: bool, max: usize) -> Query {
    let mut fields = Vec::new();
    if let Some(with) = with {
        fields.push(Field::text_single("with", &with.to_string()));
    }
    let mut set = SetQuery { max: Some(max), after: None, before: None, index: None };
    match position {
        Position::Latest => set.before = Some(String::new()),
        Position::After(id) if extended => fields.push(Field::text_single("after-id", id)),
        Position::After(id) => set.after = Some(id.clone()),
        Position::Before(id) if extended => {
            fields.push(Field::text_single("before-id", id));
            set.before = Some(String::new());
        }
        Position::Before(id) => set.before = Some(id.clone()),
    }
    Query {
        queryid: Some(QueryId(query_id.to_owned())),
        node: None,
        form: Some(DataForm::new(DataFormType::Submit, ns::MAM, fields)),
        set: Some(set),
        flip_page: false,
    }
}

/// Fetches one page from `archive` (`None`: our own) and stores what's new.
pub(crate) async fn fetch_page(
    inner: &Arc<Inner>,
    archive: Option<&BareJid>,
    with: Option<&Jid>,
    position: Position,
) -> Result<Page> {
    fetch(inner, archive, with, position, MAX_MAM_PAGE).await
}

async fn fetch(
    inner: &Arc<Inner>,
    archive: Option<&BareJid>,
    with: Option<&Jid>,
    position: Position,
    max: usize,
) -> Result<Page> {
    let extended = inner.rt().server.features.iter().any(|f| f == NS_MAM_EXTENDED) && archive.is_none();
    let query_id = new_id();
    let mut results = inner.link.route_mam(&query_id, archive.cloned());
    let query = build_query(&query_id, with, &position, extended, max);
    let to = archive.map(|a| Jid::from(a.clone()));
    let answer = inner.link.iq_set(to, query).await;
    inner.link.unroute_mam(&query_id);
    let fin =
        answer?.and_then(|el| Fin::try_from(el).ok()).ok_or_else(|| XmppError::other("invalid archive answer"))?;
    let mut effects = Effects::default();
    let mut count = 0;
    while let Ok((id, forwarded)) = results.try_recv() {
        count += 1;
        if count > max {
            break;
        }
        let delay = forwarded.delay.as_ref().map(|d| d.stamp.0.timestamp_millis());
        let mut message = forwarded.message;
        // Invitations that came while I was away are in my own archive: kept as invitations,
        // never stored as messages.
        let invite = crate::muc::InviteOrigin::Archive { id: &id, sent_ms: delay.unwrap_or_else(crate::util::now_ms) };
        if archive.is_none() && crate::muc::handle_invite(inner, &mut message, invite).await {
            continue;
        }
        let origin = Origin::Archive { archive: archive.cloned(), id };
        process(inner, message, delay, origin, &mut effects).await;
    }
    let added = effects.added.values().map(Vec::len).sum();
    emit_effects(inner, effects).await;
    Ok(Page { first: fin.set.first.map(|f| f.item), last: fin.set.last, complete: fin.complete, added })
}

fn archive_key(inner: &Inner, archive: Option<&BareJid>) -> String {
    archive.unwrap_or(inner.me()).to_string()
}

/// Reads what arrived since the newest message we have, or the newest page on first use.
pub(crate) async fn catch_up(inner: &Arc<Inner>, archive: Option<&BareJid>) -> Result<()> {
    if archive.is_none() && !inner.rt().server.supports_mam {
        return Ok(());
    }
    let key = archive_key(inner, archive);
    let lookup = key.clone();
    let cursor = inner.store.call(move |c| store::mam_cursor(c, &lookup)).await?;
    match cursor.newest_id {
        None => {
            let page = fetch_page(inner, archive, None, Position::Latest).await?;
            let (newest, oldest, complete) = (page.last.clone(), page.first.clone(), page.complete);
            inner
                .store
                .call(move |c| {
                    if let Some(newest) = &newest {
                        store::mam_set_newest(c, &key, newest)?;
                    }
                    store::mam_set_oldest(c, &key, oldest.as_deref(), complete)
                })
                .await?;
        }
        Some(mut after) => {
            for _ in 0..MAX_MAM_PAGES {
                let page = fetch_page(inner, archive, None, Position::After(after.clone())).await?;
                if let Some(last) = &page.last {
                    let (key, last) = (key.clone(), last.clone());
                    inner.store.call(move |c| store::mam_set_newest(c, &key, &last)).await?;
                }
                match page.last {
                    Some(last) if !page.complete => after = last,
                    _ => break,
                }
            }
        }
    }
    let synced = archive.cloned().unwrap_or_else(|| inner.me().clone());
    inner.emit(XmppEvent::HistorySynced { archive: synced });
    if archive.is_none() {
        start_backfill(inner);
    }
    Ok(())
}

/// How far reading the own archive back has come: pages read, or done.
const BACKFILL_KEY: &str = "mam.backfill";
/// Contacts were asked for their newest archived messages.
const PROBED_KEY: &str = "mam.probed";
const DONE: &str = "done";
/// Messages asked for per contact: the newest may be one without a body (a reaction).
const PROBE_PAGE: usize = 5;

/// Lists every recent chat after a fresh sign-in, where the newest page may hold only a few:
/// reads the own archive back, then asks each contact still missing for their newest messages.
/// Runs once per account, picks up where it stopped after a pause or a relaunch, and stops at
/// a pause like other background work.
fn start_backfill(inner: &Arc<Inner>) {
    {
        let mut rt = inner.rt();
        if rt.backfilling {
            return;
        }
        rt.backfilling = true;
    }
    struct Running(Arc<Inner>);
    impl Drop for Running {
        fn drop(&mut self) {
            self.0.rt().backfilling = false;
        }
    }
    let running = Running(inner.clone());
    inner.spawner().spawn(async move {
        let inner = &running.0;
        match backfill(inner).await {
            Ok(()) => inner.emit(XmppEvent::ConversationsChanged),
            Err(error) => tracing::info!(%error, "reading the archive back stopped"),
        }
    });
}

async fn backfill(inner: &Arc<Inner>) -> Result<()> {
    let key = archive_key(inner, None);
    let state = inner.store.call(|c| store::meta_get(c, BACKFILL_KEY)).await?;
    if state.as_deref() != Some(DONE) {
        let mut pages: usize = state.and_then(|s| s.parse().ok()).unwrap_or(0);
        while pages < MAX_MAM_PAGES {
            let lookup = key.clone();
            let (cursor, chats) =
                inner.store.call(move |c| Ok((store::mam_cursor(c, &lookup)?, chat_count(c)?))).await?;
            let Some(before) = cursor.oldest_id.filter(|_| !cursor.reached_start) else { break };
            if chats >= BACKFILL_CONVERSATIONS {
                break;
            }
            let page = fetch_page(inner, None, None, Position::Before(before)).await?;
            pages += 1;
            let (key, first, complete) = (key.clone(), page.first.clone(), page.complete || page.first.is_none());
            let done = pages.to_string();
            inner
                .store
                .call(move |c| {
                    store::mam_set_oldest(c, &key, first.as_deref(), complete)?;
                    store::meta_set(c, BACKFILL_KEY, Some(&done))
                })
                .await?;
        }
        inner.store.call(|c| store::meta_set(c, BACKFILL_KEY, Some(DONE))).await?;
    }
    if inner.store.call(|c| store::meta_get(c, PROBED_KEY)).await?.as_deref() != Some(DONE) {
        probe_contacts(inner).await?;
        inner.store.call(|c| store::meta_set(c, PROBED_KEY, Some(DONE))).await?;
    }
    Ok(())
}

fn chat_count(c: &rusqlite::Connection) -> rusqlite::Result<usize> {
    let kind = ConversationKind::Chat.as_str();
    c.query_row("SELECT COUNT(*) FROM conversations WHERE kind = ?1", [kind], |r| r.get::<_, i64>(0))
        .map(|n| usize::try_from(n).unwrap_or(0))
}

/// The contacts with no conversation here, people I share presence with first.
async fn unprobed_contacts(inner: &Arc<Inner>) -> Result<Vec<BareJid>> {
    let me = inner.me().clone();
    let mut rows = inner
        .store
        .call(|c| {
            let mut rows = Vec::new();
            for row in store::roster_list(c)? {
                if store::conversation_id(c, &row.jid)?.is_none() {
                    rows.push(row);
                }
            }
            Ok(rows)
        })
        .await?;
    rows.sort_by_key(|r| r.subscription == Subscription::None);
    Ok(rows
        .into_iter()
        .filter_map(|r| BareJid::new(&r.jid).ok())
        .filter(|j| j.node().is_some() && *j != me)
        .take(MAX_ARCHIVE_PROBES)
        .collect())
}

/// Asks the own archive for each contact's newest messages, a few requests at a time. A server
/// that asks to slow down gets a pause and one more try; a lost connection stops it all.
async fn probe_contacts(inner: &Arc<Inner>) -> Result<()> {
    use futures_util::{TryStreamExt, stream};
    let contacts = unprobed_contacts(inner).await?;
    stream::iter(contacts.into_iter().map(Ok))
        .try_for_each_concurrent(ARCHIVE_PROBE_CONCURRENCY, |contact| async move {
            let with = Jid::from(contact);
            let mut result = fetch(inner, None, Some(&with), Position::Latest, PROBE_PAGE).await;
            if matches!(result, Err(XmppError::RateLimited)) {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                result = fetch(inner, None, Some(&with), Position::Latest, PROBE_PAGE).await;
            }
            match result {
                Ok(_) => Ok(()),
                Err(error @ XmppError::NotConnected) => Err(error),
                Err(error) => {
                    tracing::debug!(%error, "couldn't read a contact's newest messages");
                    Ok(())
                }
            }
        })
        .await
}

/// Full-text search in archives (XEP-0431).
pub(crate) const NS_FULLTEXT: &str = "urn:xmpp:fulltext:0";
const FULLTEXT_FIELD: &str = "{urn:xmpp:fulltext:0}fulltext";
/// The most results one search page asks for.
const MAX_SEARCH_PAGE: usize = 100;

/// What an archive search asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchiveSearch<'a> {
    /// The words, as the person typed them; the server decides how they match.
    pub words: &'a str,
    /// Only this one-to-one conversation.
    pub with: Option<&'a BareJid>,
    /// Sent at or after this time (milliseconds since 1970).
    pub after_ms: Option<i64>,
    /// Sent before this time.
    pub before_ms: Option<i64>,
    /// Where the previous page started (`ArchiveSearchPage::before`); `None` for the newest page.
    pub before: Option<&'a str>,
    /// How many results at most (at most 100).
    pub max: usize,
}

fn xep82(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

fn search_query(query_id: &str, search: &ArchiveSearch<'_>) -> Query {
    let mut fields = vec![Field::text_single(FULLTEXT_FIELD, search.words.trim())];
    if let Some(with) = search.with {
        fields.push(Field::text_single("with", with.as_str()));
    }
    if let Some(start) = search.after_ms.and_then(xep82) {
        fields.push(Field::text_single("start", &start));
    }
    // `end` is inclusive; "before" isn't.
    if let Some(end) = search.before_ms.map(|ms| ms.saturating_sub(1)).and_then(xep82) {
        fields.push(Field::text_single("end", &end));
    }
    Query {
        queryid: Some(QueryId(query_id.to_owned())),
        node: None,
        form: Some(DataForm::new(DataFormType::Submit, ns::MAM, fields)),
        set: Some(SetQuery {
            max: Some(search.max.clamp(1, MAX_SEARCH_PAGE)),
            after: None,
            before: Some(search.before.unwrap_or_default().to_owned()),
            index: None,
        }),
        flip_page: false,
    }
}

/// A search result as a hit, if it's something to show: a one-to-one message with words the
/// server could read. Encrypted messages (only their fallback text is readable), corrections,
/// retractions and group chat messages are left out.
fn hit_of(me: &BareJid, archive_id: &str, forwarded: &xmpp_parsers::forwarding::Forwarded) -> Option<ArchiveHit> {
    use xmpp_parsers::message::MessageType;
    let message = &forwarded.message;
    if message.type_ == MessageType::Groupchat || message.type_ == MessageType::Error {
        return None;
    }
    let hidden = [
        ("encrypted", "eu.siacs.conversations.axolotl"),
        ("replace", ns::MESSAGE_CORRECT),
        ("retract", crate::payloads::NS_RETRACT),
        ("x", ns::MUC_USER),
    ];
    if message.payloads.iter().any(|p| hidden.iter().any(|&(name, namespace)| p.is(name, namespace))) {
        return None;
    }
    let (_, body) = message.get_best_body_cloned(vec![])?;
    let body = clean_body(&body)?;
    let from = message.from.as_ref()?.to_bare();
    let outgoing = from == *me;
    let conversation = if outgoing { message.to.as_ref()?.to_bare() } else { from };
    if conversation == *me || conversation.node().is_none() {
        return None;
    }
    let timestamp_ms = forwarded.delay.as_ref().map(|d| d.stamp.0.timestamp_millis())?;
    Some(ArchiveHit { archive_id: clean_id(archive_id)?, conversation, outgoing, body, timestamp_ms })
}

impl XmppAccount {
    /// Whether our own archive can be searched by words on the server (XEP-0431).
    pub fn can_search_archive(&self) -> bool {
        let rt = self.inner.rt();
        rt.server.supports_mam && rt.server.features.iter().any(|f| f == NS_FULLTEXT)
    }

    /// Searches our own archive by words on the server, newest first, without storing what it
    /// finds (a stored result far back would leave a gap in the conversation's history). Only
    /// one-to-one messages the server can read come back: group chats aren't in our archive,
    /// and encrypted messages are left out.
    pub async fn search_archive(&self, search: ArchiveSearch<'_>) -> Result<ArchiveSearchPage> {
        if !self.can_search_archive() {
            return Err(XmppError::Unsupported { feature: NS_FULLTEXT.into() });
        }
        if search.words.trim().is_empty() {
            return Ok(ArchiveSearchPage::default());
        }
        let query_id = new_id();
        let mut results = self.inner.link.route_mam(&query_id, None);
        let answer = self.inner.link.iq_set(None, search_query(&query_id, &search)).await;
        self.inner.link.unroute_mam(&query_id);
        let fin =
            answer?.and_then(|el| Fin::try_from(el).ok()).ok_or_else(|| XmppError::other("invalid archive answer"))?;
        let me = self.jid().clone();
        let mut hits = Vec::new();
        let mut count = 0;
        while let Ok((id, forwarded)) = results.try_recv() {
            count += 1;
            if count > MAX_SEARCH_PAGE {
                break;
            }
            hits.extend(hit_of(&me, &id, &forwarded));
        }
        hits.reverse();
        let before = if fin.complete { None } else { fin.set.first.map(|f| f.item) };
        Ok(ArchiveSearchPage { hits, before })
    }

    /// Loads one page of older history for a conversation from the server's archive, before
    /// the oldest message stored. Returns how many messages were new.
    pub async fn load_older(&self, conversation: &(impl crate::models::ConversationJid + ?Sized)) -> Result<usize> {
        let conversation = conversation.conversation_jid();
        let key = conversation.to_string();
        let (conv, kind) = self
            .inner
            .store
            .call(move |c| Ok(store::conversation_id(c, &key)?.zip(store::conversation_kind(c, &key)?)))
            .await?
            .ok_or(XmppError::NotFound)?;
        let oldest = self.inner.store.call(move |c| store::oldest_stanza_id(c, conv)).await?;
        let position = oldest.map_or(Position::Latest, Position::Before);
        let page = match kind {
            ConversationKind::Chat | ConversationKind::Private => {
                if !self.inner.rt().server.supports_mam {
                    return Err(XmppError::Unsupported { feature: ns::MAM.into() });
                }
                fetch_page(&self.inner, None, Some(&conversation), position).await?
            }
            ConversationKind::Group => fetch_page(&self.inner, Some(&conversation.to_bare()), None, position).await?,
        };
        Ok(page.added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(query: Query) -> minidom::Element {
        query.into()
    }

    #[test]
    fn catch_up_pages_after_the_newest_id() {
        let query = element(build_query("q", None, &Position::After("abc".into()), false, 250));
        let set = query.get_child("set", ns::RSM).expect("rsm");
        assert_eq!(set.get_child("after", ns::RSM).map(|a| a.text()).as_deref(), Some("abc"));
        assert_eq!(set.get_child("max", ns::RSM).map(|a| a.text()).as_deref(), Some("250"));
    }

    #[test]
    fn extended_servers_get_after_id() {
        let query = element(build_query("q", None, &Position::After("abc".into()), true, 250));
        let form = query.get_child("x", ns::DATA_FORMS).expect("form");
        assert!(form.children().any(|f| f.attr("var") == Some("after-id")));
    }

    #[test]
    fn a_search_asks_for_words_and_pages_back() {
        let bob = BareJid::new("bob@x").expect("jid");
        let search = ArchiveSearch {
            words: " pizza ",
            with: Some(&bob),
            after_ms: Some(1_000),
            before_ms: Some(2_000),
            before: Some("abc"),
            max: 500,
        };
        let query = element(search_query("q", &search));
        let form = query.get_child("x", ns::DATA_FORMS).expect("form");
        let value = |var: &str| {
            form.children()
                .find(|f| f.attr("var") == Some(var))
                .and_then(|f| f.get_child("value", ns::DATA_FORMS))
                .map(|v| v.text())
        };
        assert_eq!(value(FULLTEXT_FIELD).as_deref(), Some("pizza"));
        assert_eq!(value("with").as_deref(), Some("bob@x"));
        assert_eq!(value("start").as_deref(), Some("1970-01-01T00:00:01.000Z"));
        assert_eq!(value("end").as_deref(), Some("1970-01-01T00:00:01.999Z"));
        let set = query.get_child("set", ns::RSM).expect("rsm");
        assert_eq!(set.get_child("before", ns::RSM).map(|b| b.text()).as_deref(), Some("abc"));
        assert_eq!(set.get_child("max", ns::RSM).map(|m| m.text()).as_deref(), Some("100"));
    }

    fn forwarded(xml: &str) -> xmpp_parsers::forwarding::Forwarded {
        let message: minidom::Element = xml.parse().expect("xml");
        let stamp: xmpp_parsers::date::DateTime = "2026-01-02T03:04:05Z".parse().expect("date");
        xmpp_parsers::forwarding::Forwarded {
            delay: Some(xmpp_parsers::delay::Delay { from: None, stamp, data: None }),
            message: xmpp_parsers::message::Message::try_from(message).expect("message"),
        }
    }

    #[test]
    fn only_readable_one_to_one_results_are_hits() {
        let me = BareJid::new("me@x").expect("jid");
        let sent = forwarded(
            "<message xmlns='jabber:client' from='me@x/phone' to='bob@x' type='chat'><body>pizza?</body></message>",
        );
        let hit = hit_of(&me, "id1", &sent).expect("a hit");
        assert!(hit.outgoing);
        assert_eq!(hit.conversation.as_str(), "bob@x");
        assert_eq!(
            hit.timestamp_ms,
            chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z").expect("t").timestamp_millis()
        );
        let received =
            forwarded("<message xmlns='jabber:client' from='bob@x/a' to='me@x'><body>pizza!</body></message>");
        assert_eq!(hit_of(&me, "id2", &received).map(|h| h.conversation.to_string()).as_deref(), Some("bob@x"));
        let encrypted = forwarded(
            "<message xmlns='jabber:client' from='bob@x/a' to='me@x'><body>I sent you an OMEMO encrypted message</body>\
             <encrypted xmlns='eu.siacs.conversations.axolotl'/></message>",
        );
        assert_eq!(hit_of(&me, "id3", &encrypted), None);
        let group = forwarded(
            "<message xmlns='jabber:client' from='room@rooms.x/bob' to='me@x' type='groupchat'><body>pizza</body></message>",
        );
        assert_eq!(hit_of(&me, "id4", &group), None);
    }

    #[test]
    fn the_latest_page_asks_before_nothing() {
        let query = element(build_query("q", Some(&Jid::new("bob@x").expect("jid")), &Position::Latest, false, 50));
        let set = query.get_child("set", ns::RSM).expect("rsm");
        assert!(set.get_child("before", ns::RSM).is_some());
        let form = query.get_child("x", ns::DATA_FORMS).expect("form");
        assert!(form.children().any(|f| f.attr("var") == Some("with")));
    }
}
