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
    limits::{MAX_MAM_PAGE, MAX_MAM_PAGES},
    models::{ConversationKind, XmppEvent},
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
    let extended = inner.rt().server.features.iter().any(|f| f == NS_MAM_EXTENDED) && archive.is_none();
    let query_id = new_id();
    let mut results = inner.link.route_mam(&query_id, archive.cloned());
    let query = build_query(&query_id, with, &position, extended, MAX_MAM_PAGE);
    let to = archive.map(|a| Jid::from(a.clone()));
    let answer = inner.link.iq_set(to, query).await;
    inner.link.unroute_mam(&query_id);
    let fin =
        answer?.and_then(|el| Fin::try_from(el).ok()).ok_or_else(|| XmppError::other("invalid archive answer"))?;
    let mut effects = Effects::default();
    let mut count = 0;
    while let Ok((id, forwarded)) = results.try_recv() {
        count += 1;
        if count > MAX_MAM_PAGE {
            break;
        }
        let delay = forwarded.delay.as_ref().map(|d| d.stamp.0.timestamp_millis());
        let origin = Origin::Archive { archive: archive.cloned(), id };
        process(inner, forwarded.message, delay, origin, &mut effects).await;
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
    Ok(())
}

impl XmppAccount {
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
    fn the_latest_page_asks_before_nothing() {
        let query = element(build_query("q", Some(&Jid::new("bob@x").expect("jid")), &Position::Latest, false, 50));
        let set = query.get_child("set", ns::RSM).expect("rsm");
        assert!(set.get_child("before", ns::RSM).is_some());
        let form = query.get_child("x", ns::DATA_FORMS).expect("form");
        assert!(form.children().any(|f| f.attr("var") == Some("with")));
    }
}
