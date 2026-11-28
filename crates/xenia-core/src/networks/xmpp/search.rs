//! Message search in an XMPP account, from two places merged like Matrix's search:
//!
//! - what this device has stored, walked newest first, one conversation after another (every
//!   conversation, encrypted ones included: only this device can read those);
//! - the server's archive, when it can search by words (XEP-0431, `urn:xmpp:fulltext:0`):
//!   asked only about one-to-one conversations that aren't encrypted, since the server can't
//!   read encrypted ones and would only learn the words. Group chats aren't in my archive.
//!
//! A message found in both is shown once, as this device's copy. One only the server found
//! names its archive id (`convert::archive_handle`); a timeline opened on it pages back to it.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use async_trait::async_trait;
use tokio::sync::Mutex;
use xenia_xmpp::{ArchiveHit, ArchiveSearch, BareJid, ConversationKind, Jid, MessageId, XmppAccount};

use super::convert;
use crate::{
    content::{Body, one_line},
    error::Result,
    ids::AccountId,
    network::SearchEngine,
    search::{MessageHit, SearchCoverage, SearchFilters},
    text::normalize_for_search,
};

/// Hits handed out per batch, from each place.
const BATCH: usize = 20;
/// Messages read from the database at a time.
const PAGE: usize = 200;

struct Walk {
    /// Conversations still to search, and where each is up to.
    conversations: Vec<(Jid, ConversationKind)>,
    position: Option<MessageId>,
    searched_back_to_ms: Option<i64>,
    done: bool,
}

/// What the server's search may be asked about.
pub(crate) struct ServerScope {
    /// One conversation, or `None` for all of them.
    pub with: Option<BareJid>,
    /// The conversations its results may come from: those it can read.
    pub readable: HashSet<BareJid>,
}

struct Server {
    scope: ServerScope,
    /// Where the next page starts.
    before: Option<String>,
    done: bool,
    answered: bool,
}

pub(crate) struct XmppSearch {
    account_id: AccountId,
    account: XmppAccount,
    query: String,
    words: Vec<String>,
    filters: SearchFilters,
    walk: Mutex<Walk>,
    server: Mutex<Option<Server>>,
    /// Archive ids already handed out, so a message found in both places shows once.
    seen: Mutex<HashSet<String>>,
    cancelled: AtomicBool,
}

impl XmppSearch {
    pub(crate) fn new(
        account_id: AccountId,
        account: XmppAccount,
        query: String,
        filters: SearchFilters,
        mut conversations: Vec<(Jid, ConversationKind)>,
        server: Option<ServerScope>,
    ) -> Arc<Self> {
        conversations.reverse();
        let words: Vec<String> = query.split_whitespace().map(fold).filter(|w| !w.is_empty()).collect();
        let server = server
            .filter(|s| !s.readable.is_empty() && !words.is_empty() && account.can_search_archive())
            .map(|scope| Server { scope, before: None, done: false, answered: false });
        Arc::new(Self {
            account_id,
            account,
            query,
            words,
            filters,
            walk: Mutex::new(Walk { conversations, position: None, searched_back_to_ms: None, done: false }),
            server: Mutex::new(server),
            seen: Mutex::new(HashSet::new()),
            cancelled: AtomicBool::new(false),
        })
    }

    fn matches(&self, text: &str, sender: &str, timestamp_ms: i64) -> bool {
        let folded = fold(text);
        !self.words.is_empty()
            && self.words.iter().all(|w| folded.contains(w.as_str()))
            && self.passes(sender, timestamp_ms)
    }

    fn passes(&self, sender: &str, timestamp_ms: i64) -> bool {
        let f = &self.filters;
        (f.senders.is_empty() || f.senders.iter().any(|s| s == sender))
            && f.after_ms.is_none_or(|after| timestamp_ms >= after)
            && f.before_ms.is_none_or(|before| timestamp_ms < before)
    }

    /// The next hits from what this device has stored.
    async fn next_local(&self) -> Result<Vec<MessageHit>> {
        let mut walk = self.walk.lock().await;
        let mut hits = Vec::new();
        let me = self.account.jid().clone();
        while hits.len() < BATCH && !self.cancelled.load(Ordering::Acquire) {
            let Some((jid, kind)) = walk.conversations.last().cloned() else {
                walk.done = true;
                break;
            };
            let page = self.account.messages(&jid, walk.position, PAGE).await.map_err(convert::error)?;
            let mut seen = self.seen.lock().await;
            for message in page.messages.iter().rev() {
                let Some(body) = message.body.as_deref().filter(|_| message.retraction.is_none()) else { continue };
                let sender = convert::sender_id(message, &me, kind);
                if !self.matches(body, &sender, message.timestamp_ms) {
                    continue;
                }
                if let Some(archive_id) = &message.stanza_id
                    && !seen.insert(archive_id.clone())
                {
                    continue;
                }
                hits.push(MessageHit {
                    account_id: self.account_id.clone(),
                    room_id: jid.to_string(),
                    event_id: convert::row_id(message.id),
                    sender_name: message
                        .sender
                        .nick
                        .clone()
                        .unwrap_or_else(|| sender.split('@').next().unwrap_or_default().to_owned()),
                    sender_id: sender,
                    sender_avatar_url: None,
                    is_own: message.is_outgoing,
                    body: convert::body_of(message),
                    text: body.to_owned(),
                    timestamp_ms: message.timestamp_ms,
                });
            }
            drop(seen);
            if let Some(oldest) = page.messages.first() {
                walk.searched_back_to_ms = Some(oldest.timestamp_ms);
            }
            match (page.has_more_before, page.messages.first()) {
                (true, Some(oldest)) => walk.position = Some(oldest.id),
                _ => {
                    walk.conversations.pop();
                    walk.position = None;
                }
            }
        }
        Ok(hits)
    }

    /// The next page of the server's results; `None` when it has no more (or can't search).
    async fn next_from_server(&self) -> Option<Vec<MessageHit>> {
        let mut guard = self.server.lock().await;
        let server = guard.as_mut().filter(|s| !s.done)?;
        let search = ArchiveSearch {
            words: &self.query,
            with: server.scope.with.as_ref(),
            after_ms: self.filters.after_ms,
            before_ms: self.filters.before_ms,
            before: server.before.as_deref(),
            max: BATCH,
        };
        let page = match self.account.search_archive(search).await {
            Ok(page) => page,
            Err(error) => {
                // Offline, or the server refused: this device's history still answers.
                tracing::info!("The XMPP server's search didn't answer: {error}");
                server.done = true;
                return None;
            }
        };
        server.answered = true;
        server.done = page.before.is_none() || page.hits.is_empty();
        server.before = page.before;
        let me = self.account.jid().clone();
        let readable: Vec<ArchiveHit> =
            page.hits.into_iter().filter(|h| server.scope.readable.contains(&h.conversation)).collect();
        drop(guard);
        let mut hits = Vec::new();
        for hit in readable {
            let sender = if hit.outgoing { me.to_string() } else { hit.conversation.to_string() };
            if !self.passes(&sender, hit.timestamp_ms) || !self.seen.lock().await.insert(hit.archive_id.clone()) {
                continue;
            }
            // This device's copy when it has one, so the hit opens the stored message.
            let stored = self.account.message_by_archive_id(&hit.conversation, &hit.archive_id).await.ok().flatten();
            let (event_id, body) = match &stored {
                Some(message) => (convert::row_id(message.id), convert::body_of(message)),
                None => (convert::archive_handle(&hit.archive_id), Body::Text { text: one_line(&hit.body) }),
            };
            hits.push(MessageHit {
                account_id: self.account_id.clone(),
                room_id: hit.conversation.to_string(),
                event_id,
                sender_name: sender.split('@').next().unwrap_or_default().to_owned(),
                sender_id: sender,
                sender_avatar_url: None,
                is_own: hit.outgoing,
                body,
                text: hit.body,
                timestamp_ms: hit.timestamp_ms,
            });
        }
        Some(hits)
    }
}

/// Lowercased, without accents, curly apostrophes straight.
fn fold(text: &str) -> String {
    normalize_for_search(text).replace(['\u{2019}', '\u{2018}'], "'")
}

#[async_trait]
impl SearchEngine for XmppSearch {
    async fn next_batch(&self) -> Result<Option<Vec<MessageHit>>> {
        if self.cancelled.load(Ordering::Acquire) {
            return Ok(None);
        }
        // The server first, so what it found is known when the walk reaches the same message.
        let server = self.next_from_server().await;
        let local = self.next_local().await?;
        let local_done = self.walk.lock().await.done;
        let mut hits: Vec<MessageHit> = server.unwrap_or_default().into_iter().chain(local).collect();
        // Both found the same stored message (by its row): once.
        let mut rows = HashSet::new();
        hits.retain(|h| rows.insert(h.event_id.clone()));
        hits.sort_by_key(|h| std::cmp::Reverse(h.timestamp_ms));
        let server_done = self.server.lock().await.as_ref().is_none_or(|s| s.done);
        if hits.is_empty() && local_done && server_done {
            return Ok(None);
        }
        Ok(Some(hits))
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    async fn coverage(&self) -> SearchCoverage {
        let includes_server = self.server.lock().await.as_ref().is_some_and(|s| s.answered);
        let walk = self.walk.lock().await;
        SearchCoverage {
            includes_server,
            walks_history: false,
            searched_back_to_ms: walk.searched_back_to_ms,
            reached_start: walk.done,
            history_failed: false,
        }
    }
}
