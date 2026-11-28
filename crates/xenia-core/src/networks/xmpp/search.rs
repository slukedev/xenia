//! Message search in an XMPP account: what this device has stored, walked newest first, one
//! conversation after another. XMPP archives can't be searched by words on the server, so the
//! coverage says it's this device's history only.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use async_trait::async_trait;
use tokio::sync::Mutex;
use xenia_xmpp::{ConversationKind, Jid, MessageId, XmppAccount};

use super::convert;
use crate::{
    error::Result,
    ids::AccountId,
    network::SearchEngine,
    search::{MessageHit, SearchCoverage, SearchFilters},
    text::normalize_for_search,
};

/// Hits handed out per batch.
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

pub(crate) struct XmppSearch {
    account_id: AccountId,
    account: XmppAccount,
    words: Vec<String>,
    filters: SearchFilters,
    walk: Mutex<Walk>,
    cancelled: AtomicBool,
}

impl XmppSearch {
    pub(crate) fn new(
        account_id: AccountId,
        account: XmppAccount,
        query: String,
        filters: SearchFilters,
        mut conversations: Vec<(Jid, ConversationKind)>,
    ) -> Arc<Self> {
        conversations.reverse();
        let words = query.split_whitespace().map(fold).filter(|w| !w.is_empty()).collect();
        Arc::new(Self {
            account_id,
            account,
            words,
            filters,
            walk: Mutex::new(Walk { conversations, position: None, searched_back_to_ms: None, done: false }),
            cancelled: AtomicBool::new(false),
        })
    }

    fn matches(&self, text: &str, sender: &str, timestamp_ms: i64) -> bool {
        let folded = fold(text);
        let f = &self.filters;
        !self.words.is_empty()
            && self.words.iter().all(|w| folded.contains(w.as_str()))
            && (f.senders.is_empty() || f.senders.iter().any(|s| s == sender))
            && f.after_ms.is_none_or(|after| timestamp_ms >= after)
            && f.before_ms.is_none_or(|before| timestamp_ms < before)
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
        let mut walk = self.walk.lock().await;
        let mut hits = Vec::new();
        let me = self.account.jid().clone();
        while hits.len() < BATCH && !self.cancelled.load(Ordering::Acquire) {
            let Some((jid, kind)) = walk.conversations.last().cloned() else {
                walk.done = true;
                break;
            };
            let page = self.account.messages(&jid, walk.position, PAGE).await.map_err(convert::error)?;
            for message in page.messages.iter().rev() {
                let Some(body) = message.body.as_deref().filter(|_| message.retraction.is_none()) else { continue };
                let sender = convert::sender_id(message, &me, kind);
                if !self.matches(body, &sender, message.timestamp_ms) {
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
        if hits.is_empty() && walk.done {
            return Ok(None);
        }
        Ok(Some(hits))
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    async fn coverage(&self) -> SearchCoverage {
        let walk = self.walk.lock().await;
        SearchCoverage {
            includes_server: false,
            walks_history: false,
            searched_back_to_ms: walk.searched_back_to_ms,
            reached_start: walk.done,
            history_failed: false,
        }
    }
}
