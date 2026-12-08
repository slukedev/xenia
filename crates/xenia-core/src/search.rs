//! Search: messages from up to three places at once, merged. This device's encrypted index
//! covers end-to-end encrypted rooms, which the server can't read; the server's search covers
//! every unencrypted message, including ones this device has never downloaded. In one
//! conversation, a walk back through its history covers what neither can: encrypted messages
//! this device never received, and filters without words ("photos from Maya").

mod matcher;

use std::{
    collections::{HashSet, VecDeque},
    pin::Pin,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
};

use futures_util::{Stream, StreamExt};
use matrix_sdk::{
    Client, Room,
    deserialized_responses::TimelineEvent,
    room::MessagesOptions,
    ruma::OwnedEventId,
    ruma::{
        MilliSecondsSinceUnixEpoch, OwnedRoomId, OwnedUserId, UInt,
        api::client::search::search_events::v3::{Categories, Criteria, EventContext, OrderBy, Request},
        events::AnySyncTimelineEvent,
        serde::Raw,
    },
};
use matrix_sdk_ui::timeline::{Profile, TimelineItemContent};
use regex::Regex;
use tokio::sync::Mutex;
use tracing::warn;

use crate::{
    client::MatrixAccount,
    content::{Body, Summary, mentions_me, summarize_msg_like},
    error::{Result, XeniaError},
    ids::{AccountId, ConversationRef},
    models::Scope,
    network::{SearchArea, SearchEngine},
    runtime::run,
    text::TextMark,
};

pub(crate) use matcher::Terms;

/// Results asked for per batch, from each source.
const BATCH: usize = 20;
/// Messages asked of the server per page of a history walk, and the most pages one batch reads
/// before handing back what it has, so the app can say how far back it got.
const WALK_PAGE: u32 = 100;
const WALK_PAGES_PER_BATCH: usize = 8;
/// Rounds one batch asks its sources for before handing back nothing new.
const ROUNDS: usize = 8;

/// What a search can be narrowed to besides its words.
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct SearchFilters {
    /// Only messages from these people, by Matrix ID. Empty: anyone.
    pub senders: Vec<String>,
    /// Only messages that mention me.
    pub mentions_me: bool,
    /// Only these kinds of message. Empty: any.
    pub kinds: Vec<MessageKind>,
    /// Sent at or after this time (milliseconds since 1970).
    pub after_ms: Option<i64>,
    /// Sent before this time.
    pub before_ms: Option<i64>,
}

impl SearchFilters {
    fn is_empty(&self) -> bool {
        *self == SearchFilters::default()
    }
}

/// A kind of message to search for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum MessageKind {
    Photo,
    Video,
    File,
    /// A message with a web link in it.
    Link,
    /// Voice messages and other audio.
    Audio,
    Poll,
}

/// How far a conversation's history walk has got, for the app to say what's covered.
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct SearchCoverage {
    /// The server's search answered, so results reach past what this device has downloaded.
    pub includes_server: bool,
    /// This search walks the conversation's history.
    pub walks_history: bool,
    /// The oldest message the walk has read so far.
    pub searched_back_to_ms: Option<i64>,
    /// The walk reached the start of the conversation (or the earliest date asked for).
    pub reached_start: bool,
    /// The walk stopped because the history couldn't be read (offline, or the server refused).
    pub history_failed: bool,
}

static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:https?://|www\.)\S").expect("valid link pattern"));

/// What a message is, as far as the filters care.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Facts {
    /// Its words, and a file's name.
    text: String,
    kind: Option<MessageKind>,
    has_link: bool,
    sender: String,
    mentions_me: bool,
    timestamp_ms: i64,
}

impl Facts {
    fn of(body: &Body, sender: &str, mentions_me: bool, timestamp_ms: i64) -> Facts {
        let words = body.text().unwrap_or_default();
        let text = match body {
            Body::File { name, .. } => format!("{name} {words}"),
            _ => words.to_owned(),
        };
        let kind = match body {
            Body::Image { .. } | Body::Gallery { .. } | Body::Sticker { .. } => Some(MessageKind::Photo),
            Body::Video { .. } => Some(MessageKind::Video),
            Body::File { .. } => Some(MessageKind::File),
            Body::Audio { .. } | Body::Voice => Some(MessageKind::Audio),
            Body::Poll { .. } => Some(MessageKind::Poll),
            _ => None,
        };
        Facts { has_link: LINK.is_match(words), text, kind, sender: sender.to_owned(), mentions_me, timestamp_ms }
    }
}

/// The words and filters of one search, checked against each message found.
#[derive(Debug, Clone)]
struct Query {
    /// The query's words: a message must have every one.
    terms: Terms,
    filters: SearchFilters,
}

impl Query {
    fn new(query: &str, filters: SearchFilters) -> Query {
        Query { terms: Terms::new(query), filters }
    }

    fn has_words(&self) -> bool {
        !self.terms.is_empty()
    }

    /// Whether there's anything to look for at all.
    fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.filters.is_empty()
    }

    /// Every source's results are checked here, by one rule: the index and the server match
    /// loosely (any word, stems), which would list messages that don't answer the query.
    fn matches(&self, facts: &Facts) -> bool {
        let f = &self.filters;
        if !f.senders.is_empty() && !f.senders.contains(&facts.sender) {
            return false;
        }
        if f.mentions_me && !facts.mentions_me {
            return false;
        }
        if f.after_ms.is_some_and(|after| facts.timestamp_ms < after)
            || f.before_ms.is_some_and(|before| facts.timestamp_ms >= before)
        {
            return false;
        }
        if !f.kinds.is_empty()
            && !f.kinds.iter().any(|kind| match kind {
                MessageKind::Link => facts.has_link,
                kind => facts.kind == Some(*kind),
            })
        {
            return false;
        }
        // Words in a message must be in its text; a filter alone matches captionless photos too.
        self.terms.is_empty() || self.terms.answer(&facts.text).is_some()
    }

    /// Filters only the walk can apply: the server's search narrows by sender, nothing else.
    fn needs_walk(&self) -> bool {
        let f = &self.filters;
        f.mentions_me || !f.kinds.is_empty() || f.after_ms.is_some() || f.before_ms.is_some()
    }
}

/// Where to search.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SearchScope {
    /// Some accounts' conversations, or every account's when `accounts` is empty; only chats or
    /// only rooms when `kind` says so.
    Accounts { accounts: Vec<AccountId>, kind: Option<Scope> },
    /// One conversation, from its Details.
    Conversation { conversation: ConversationRef },
}

/// A message that matched.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MessageHit {
    /// The account it's in: with `room_id`, the conversation to open.
    pub account_id: AccountId,
    pub room_id: String,
    pub event_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub sender_avatar_url: Option<String>,
    pub is_own: bool,
    pub body: Body,
    /// The words that matched against.
    pub text: String,
    pub timestamp_ms: i64,
    /// How well it answers the query, to rank by before time: the words side by side outrank
    /// the same words apart. Zero for a search by filters alone.
    pub score: u32,
    /// `text` on one line, cut to start near the match, with the matching words marked.
    pub snippet: Vec<TextMark>,
}

impl MessageHit {
    /// Best first: the better answer, then the newer message.
    pub(crate) fn rank(hits: &mut [MessageHit]) {
        hits.sort_by(|a, b| b.score.cmp(&a.score).then(b.timestamp_ms.cmp(&a.timestamp_ms)));
    }
}

/// How well `text` answers and the snippet to show of it. A file's caption shows when it holds
/// the words, its name otherwise.
pub(crate) fn scored(terms: &Terms, text: &str, name: Option<&str>) -> (String, u32, Vec<TextMark>) {
    let answer = |text: &str| terms.answer(text).map(|a| a.score);
    let text = match name {
        Some(name) if answer(text).is_none() && (text.is_empty() || answer(name).is_some()) => name,
        _ => text,
    };
    (text.to_owned(), answer(text).unwrap_or(0), matcher::snippet(text, terms))
}

/// A result and, from the server, who sent it (the server's search carries profiles along).
type Found = (Room, TimelineEvent, Option<(String, Option<String>)>);

/// The local index's results in batches of `BATCH`: its streams yield bigger pages, and every
/// result is loaded before the app sees any of a batch.
struct IndexResults<T> {
    pages: Pin<Box<dyn Stream<Item = std::result::Result<Vec<T>, String>> + Send>>,
    pending: VecDeque<T>,
}

impl<T> IndexResults<T> {
    fn new<E: std::fmt::Display>(
        pages: impl Stream<Item = std::result::Result<Vec<T>, E>> + Send + 'static,
    ) -> IndexResults<T> {
        // The index's error type isn't public: only its message is kept.
        IndexResults { pages: Box::pin(pages.map(|page| page.map_err(|e| e.to_string()))), pending: VecDeque::new() }
    }

    /// The next batch, or `None` once the index runs out (or fails).
    async fn next(&mut self) -> Option<Vec<T>> {
        while self.pending.len() < BATCH {
            match self.pages.next().await {
                Some(Ok(page)) => self.pending.extend(page),
                Some(Err(error)) => {
                    warn!("The local search index failed: {error}");
                    break;
                }
                None => break,
            }
        }
        if self.pending.is_empty() {
            return None;
        }
        let take = self.pending.len().min(BATCH);
        Some(self.pending.drain(..take).collect())
    }
}

enum LocalSearch {
    /// Every joined room, or only those in `rooms` (one list's, by the list's own rules).
    Everywhere(
        Client,
        IndexResults<(OwnedRoomId, MilliSecondsSinceUnixEpoch, OwnedEventId)>,
        Option<HashSet<OwnedRoomId>>,
    ),
    Room(Room, IndexResults<(MilliSecondsSinceUnixEpoch, OwnedEventId)>),
}

impl LocalSearch {
    async fn next(&mut self) -> Option<Vec<Found>> {
        match self {
            LocalSearch::Everywhere(client, results, rooms) => {
                // A batch can be all other-list rooms: keep reading until something here matches,
                // or the index runs out, so a busy group never hides a chat's older match.
                loop {
                    let ids = results.next().await?;
                    let mut out = Vec::with_capacity(ids.len());
                    for (room_id, _timestamp, event_id) in ids {
                        if rooms.as_ref().is_some_and(|rooms| !rooms.contains(&room_id)) {
                            continue;
                        }
                        let Some(room) = client.get_room(&room_id) else { continue };
                        match room.load_or_fetch_event(&event_id, None).await {
                            Ok(event) => out.push((room, event, None)),
                            Err(error) => warn!("A search result couldn't be loaded: {error}"),
                        }
                    }
                    if !out.is_empty() || rooms.is_none() {
                        return Some(out);
                    }
                }
            }
            LocalSearch::Room(room, results) => {
                let ids = results.next().await?;
                let mut out = Vec::with_capacity(ids.len());
                for (_timestamp, event_id) in ids {
                    if let Ok(event) = room.load_or_fetch_event(&event_id, None).await {
                        out.push((room.clone(), event, None));
                    }
                }
                Some(out)
            }
        }
    }
}

/// The server's search, a page at a time.
struct ServerSearch {
    term: String,
    /// The unencrypted rooms in scope, or `None` for every room I'm in (results from encrypted
    /// ones are dropped: the server can't have read them).
    rooms: Option<Vec<OwnedRoomId>>,
    /// Only these senders, when the search is narrowed to some.
    senders: Option<Vec<OwnedUserId>>,
    next_batch: Option<String>,
    is_done: bool,
    /// The server answered at least once.
    answered: bool,
}

impl ServerSearch {
    async fn next(&mut self, client: &Client) -> Option<Vec<Found>> {
        if self.is_done {
            return None;
        }
        let mut criteria = Criteria::new(self.term.clone());
        criteria.order_by = Some(OrderBy::Recent);
        criteria.filter.rooms = self.rooms.clone();
        criteria.filter.senders = self.senders.clone();
        criteria.filter.limit = UInt::new(BATCH as u64);
        criteria.filter.types = Some(vec!["m.room.message".to_owned()]);
        let mut context = EventContext::new();
        context.before_limit = UInt::MIN;
        context.after_limit = UInt::MIN;
        context.include_profile = true;
        criteria.event_context = context;
        let mut categories = Categories::new();
        categories.room_events = Some(criteria);
        let mut request = Request::new(categories);
        request.next_batch = self.next_batch.clone();

        let response = match client.send(request).await {
            Ok(response) => response,
            Err(error) => {
                // Offline, or a server without search: the local index still answers.
                warn!("Server search failed: {error}");
                self.is_done = true;
                return None;
            }
        };
        self.answered = true;
        let results = response.search_categories.room_events;
        self.next_batch = results.next_batch;
        self.is_done = self.next_batch.is_none();
        let mut out = Vec::with_capacity(results.results.len());
        for result in results.results {
            let Some(raw) = result.result else { continue };
            let Ok(Some(room_id)) = raw.get_field::<OwnedRoomId>("room_id") else { continue };
            let Some(room) = client.get_room(&room_id).filter(server_can_read) else { continue };
            let sender = raw.get_field::<OwnedUserId>("sender").ok().flatten();
            let profile = sender
                .and_then(|s| result.context.profile_info.get(&s))
                .map(|p| (p.displayname.clone().unwrap_or_default(), p.avatar_url.as_ref().map(|a| a.to_string())));
            let raw: Raw<AnySyncTimelineEvent> = raw.cast_unchecked();
            // The server indexes edits as messages of their own; the original stands for them.
            if crate::push::is_edit(&raw) {
                continue;
            }
            out.push((room, TimelineEvent::from_plaintext(raw), profile.filter(|(name, _)| !name.trim().is_empty())));
        }
        Some(out)
    }
}

/// One conversation's history, newest first, read from the server a page at a time and
/// decrypted here. Covers what the index and the server's search can't: encrypted messages this
/// device never received, and filters without words.
struct HistoryWalk {
    room: Room,
    /// Where the next page starts; `None` before the first, which starts at the newest.
    from: Option<String>,
    started: bool,
    reached_start: bool,
    failed: bool,
    oldest_ms: Option<i64>,
}

impl HistoryWalk {
    fn new(room: Room) -> HistoryWalk {
        HistoryWalk { room, from: None, started: false, reached_start: false, failed: false, oldest_ms: None }
    }

    /// Reads up to `WALK_PAGES_PER_BATCH` pages, stopping early once `BATCH` messages match.
    /// `None` once the walk has reached the start.
    async fn next(&mut self, search: &MatrixSearch) -> Option<Vec<Found>> {
        if self.reached_start {
            return None;
        }
        let mut out = Vec::new();
        for _ in 0..WALK_PAGES_PER_BATCH {
            if search.cancelled.load(Ordering::Relaxed) {
                return None;
            }
            let mut options = MessagesOptions::backward();
            options.from = self.from.clone();
            options.limit = UInt::from(WALK_PAGE);
            let page = match self.room.messages(options).await {
                Ok(page) => page,
                Err(error) => {
                    warn!("A conversation's history couldn't be read for search: {error}");
                    self.failed = true;
                    self.reached_start = true;
                    break;
                }
            };
            self.started = true;
            self.from = page.end.clone();
            if page.end.is_none() || page.chunk.is_empty() {
                self.reached_start = true;
            }
            let after = search.query.filters.after_ms;
            // A whole page older than the earliest date asked for: the rest is older still. (One
            // old event alone proves nothing; a server's clock can be off.)
            let all_older = after.is_some_and(|after| {
                page.chunk.iter().all(|e| e.timestamp().is_some_and(|t| i64::from(t.get()) < after))
            });
            for event in page.chunk {
                let Some(at) = event.timestamp().map(|t| i64::from(t.get())) else { continue };
                self.oldest_ms = Some(self.oldest_ms.map_or(at, |oldest| oldest.min(at)));
                if is_searchable_event(event.raw()) && search.examine(&self.room, &event).await.is_some() {
                    out.push((self.room.clone(), event, None));
                }
            }
            if all_older {
                self.reached_start = true;
            }
            if self.reached_start || out.len() >= BATCH {
                break;
            }
        }
        Some(out)
    }
}

/// A message, sticker or poll, not an edit or a change to the room.
fn is_searchable_event(raw: &Raw<AnySyncTimelineEvent>) -> bool {
    let kind = raw.get_field::<String>("type").ok().flatten();
    matches!(kind.as_deref(), Some("m.room.message" | "m.sticker" | "m.poll.start" | "org.matrix.msc3381.poll.start"))
        && !crate::push::is_edit(raw)
}

/// One Matrix account's part of a search.
pub(crate) struct MatrixSearch {
    account_id: AccountId,
    client: Client,
    me: String,
    my_name: String,
    query: Query,
    local: Mutex<Option<LocalSearch>>,
    server: Mutex<ServerSearch>,
    walk: Mutex<Option<HistoryWalk>>,
    /// Event IDs already returned, so a message found in more than one place shows once.
    seen: Mutex<HashSet<String>>,
    /// The app moved on to another query: stop asking the server.
    cancelled: AtomicBool,
}

impl MatrixSearch {
    /// What a message reads as and whether it matches, before anything slower (its sender's
    /// name) is looked up: most of a history walk's messages stop here.
    async fn examine(&self, room: &Room, event: &TimelineEvent) -> Option<(Body, i64)> {
        let sender = event.sender()?;
        let timestamp_ms = event.timestamp().map(|t| i64::from(t.get())).unwrap_or(0);
        let highlighted = event.push_actions().is_some_and(|actions| actions.iter().any(|a| a.is_highlight()));
        let content = TimelineItemContent::from_event(room, event.clone()).await?;
        let Summary::Message { body } = (match &content {
            TimelineItemContent::MsgLike(msg) => summarize_msg_like(msg),
            _ => return None,
        }) else {
            return None;
        };
        // Nothing to show for these: a filter on its own would list them as empty rows.
        if matches!(body, Body::Deleted | Body::Encrypted | Body::Unsupported | Body::Location) {
            return None;
        }
        let is_own = sender.as_str() == self.me;
        let mentions = !is_own
            && self.query.filters.mentions_me
            && (highlighted || mentions_me(&content, &self.me, &self.my_name));
        let facts = Facts::of(&body, sender.as_str(), mentions, timestamp_ms);
        self.query.matches(&facts).then_some((body, timestamp_ms))
    }

    async fn hit(
        &self,
        room: &Room,
        event: TimelineEvent,
        known: Option<(String, Option<String>)>,
    ) -> Option<MessageHit> {
        let (body, timestamp_ms) = self.examine(room, &event).await?;
        let sender = event.sender()?;
        let event_id = event.event_id()?;
        let is_own = sender.as_str() == self.me;
        // The server sends names with its results; the others ask the room.
        let (sender_name, avatar) = match known {
            Some((name, avatar)) => (name, avatar),
            None => {
                let profile = Profile::load(room, &sender).await;
                let avatar = profile.as_ref().and_then(|p| p.avatar_url.as_ref()).map(|a| a.to_string());
                let name = profile
                    .and_then(|p| p.display_name)
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| sender.to_string());
                (name, avatar)
            }
        };
        let (text, score, snippet) = match &body {
            Body::File { name, caption } => {
                scored(&self.query.terms, caption.as_deref().unwrap_or_default(), Some(name.as_str()))
            }
            body => scored(&self.query.terms, body.text().unwrap_or_default(), None),
        };
        Some(MessageHit {
            account_id: self.account_id.clone(),
            room_id: room.room_id().to_string(),
            event_id: event_id.to_string(),
            sender_id: sender.to_string(),
            sender_name,
            sender_avatar_url: avatar,
            is_own,
            body,
            text,
            timestamp_ms,
            score,
            snippet,
        })
    }
}

#[async_trait::async_trait]
impl SearchEngine for MatrixSearch {
    /// The next batch of results, newest first within the batch, or `None` when there are no
    /// more. Each batch asks every source together. A batch can be empty while a history walk
    /// is still going: ask again, and `coverage` says how far back it got.
    async fn next_batch(&self) -> Result<Option<Vec<MessageHit>>> {
        let this = self;
        {
            // A batch whose results were all seen already, or didn't answer the query after all,
            // asks again, a few times at most.
            for _ in 0..ROUNDS {
                if this.cancelled.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                let local = async {
                    let mut local = this.local.lock().await;
                    let found = match local.as_mut() {
                        Some(search) => search.next().await,
                        None => None,
                    };
                    if found.is_none() {
                        *local = None;
                    }
                    found
                };
                let server = async { this.server.lock().await.next(&this.client).await };
                let walk = async {
                    match this.walk.lock().await.as_mut() {
                        Some(walk) => walk.next(this).await,
                        None => None,
                    }
                };
                let (local, server, walk) = tokio::join!(local, server, walk);
                if local.is_none() && server.is_none() && walk.is_none() {
                    return Ok(None);
                }
                let walked = walk.is_some();
                let mut hits = Vec::new();
                let found =
                    local.into_iter().flatten().chain(server.into_iter().flatten()).chain(walk.into_iter().flatten());
                for (room, event, known) in found {
                    let Some(id) = event.event_id().map(ToOwned::to_owned) else { continue };
                    if this.seen.lock().await.contains(id.as_str()) {
                        continue;
                    }
                    if let Some(hit) = this.hit(&room, event, known).await {
                        this.seen.lock().await.insert(id.to_string());
                        hits.push(hit);
                    }
                }
                // A walk's batch is worth reporting even when empty: it got further back.
                if !hits.is_empty() || walked {
                    MessageHit::rank(&mut hits);
                    return Ok(Some(hits));
                }
            }
            Ok(Some(Vec::new()))
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    async fn coverage(&self) -> SearchCoverage {
        let includes_server = self.server.lock().await.answered;
        match self.walk.lock().await.as_ref() {
            Some(walk) => SearchCoverage {
                includes_server,
                walks_history: true,
                searched_back_to_ms: walk.started.then_some(walk.oldest_ms).flatten(),
                reached_start: walk.reached_start && !walk.failed,
                history_failed: walk.failed,
            },
            None => SearchCoverage { includes_server, ..SearchCoverage::default() },
        }
    }
}

impl MatrixAccount {
    /// Starts this account's part of a message search: words, filters, or both. Filters without
    /// words only work in one conversation, where the history can be walked.
    pub(crate) async fn search_messages(
        &self,
        query: String,
        area: SearchArea,
        filters: SearchFilters,
    ) -> Result<Arc<MatrixSearch>> {
        let core = self.core().await?;
        let snapshot = self.room_snapshot();
        run(async move {
            let term = query.trim().to_owned();
            let query = Query::new(&term, filters);
            let has_words = query.has_words();
            let index_query = Terms::index_query(&term);
            let client = core.client.clone();
            let senders = (!query.filters.senders.is_empty())
                .then(|| query.filters.senders.iter().filter_map(|s| s.parse().ok()).collect::<Vec<OwnedUserId>>());
            let index = |iterator| index_query.is_some().then_some(iterator);
            let asked = index_query.clone().unwrap_or_default();
            let in_scope = |scope: Scope| -> Vec<OwnedRoomId> {
                snapshot.iter().filter(|r| r.scope == scope && !r.is_invite).filter_map(|r| r.id.parse().ok()).collect()
            };
            // Chats and Rooms search the rooms their lists show (by `is_direct`), not the SDK's
            // own idea of a DM, so a result never belongs to the other list.
            let listed = |scope: Scope| {
                let rooms = in_scope(scope);
                let local = index(LocalSearch::Everywhere(
                    client.clone(),
                    IndexResults::new(client.search_messages(asked.clone()).build()),
                    Some(rooms.iter().cloned().collect()),
                ));
                // The server can't read encrypted rooms: it would only learn the term.
                let unencrypted: Vec<OwnedRoomId> =
                    rooms.into_iter().filter(|id| client.get_room(id).is_some_and(|r| server_can_read(&r))).collect();
                let readable = !unencrypted.is_empty();
                (local, Some(unencrypted), readable, None)
            };
            // The server is asked only when something it could read is in scope: otherwise it
            // would only learn the term.
            let (local, rooms, readable, walk) = match &area {
                SearchArea::Everywhere { kind: None } => {
                    // Every room, without listing them (an account can have thousands).
                    let readable = client.joined_rooms().iter().any(server_can_read);
                    let local = index(LocalSearch::Everywhere(
                        client.clone(),
                        IndexResults::new(client.search_messages(asked.clone()).build()),
                        None,
                    ));
                    (local, None, readable, None)
                }
                SearchArea::Everywhere { kind: Some(kind) } => listed(*kind),
                SearchArea::Conversation { id: room_id } => {
                    let id: OwnedRoomId = room_id.parse()?;
                    let room = client.get_room(&id).ok_or(XeniaError::NotFound)?;
                    let readable = server_can_read(&room);
                    // The server's search already covers an unencrypted room's whole history for
                    // words and senders; anything else needs the walk.
                    let walk = (!query.is_empty() && (!readable || !has_words || query.needs_walk()))
                        .then(|| HistoryWalk::new(room.clone()));
                    let local = index(LocalSearch::Room(
                        room.clone(),
                        IndexResults::new(room.search_messages(asked.clone()).map(|page| page.map(|page| page.events))),
                    ));
                    (local, Some(vec![id]), readable, walk)
                }
            };
            Ok(Arc::new(MatrixSearch {
                account_id: core.account_id.clone(),
                client,
                me: core.user_id.clone(),
                my_name: core.my_name(),
                local: Mutex::new(local),
                server: Mutex::new(ServerSearch {
                    is_done: !readable || !has_words,
                    term,
                    rooms,
                    senders,
                    next_batch: None,
                    answered: false,
                }),
                walk: Mutex::new(walk),
                query,
                seen: Mutex::default(),
                cancelled: AtomicBool::new(false),
            }))
        })
        .await
    }
}

/// A message search across one or more accounts, from `Messenger::search_messages`. Each batch
/// asks every account's search together and merges what they found, newest first.
#[derive(uniffi::Object)]
pub struct MessageSearch {
    parts: Vec<SearchPart>,
}

struct SearchPart {
    engine: Arc<dyn SearchEngine>,
    /// It has nothing more to give (or failed, with others still answering).
    done: AtomicBool,
}

impl MessageSearch {
    pub(crate) fn new(engines: Vec<Arc<dyn SearchEngine>>) -> Arc<Self> {
        let parts = engines.into_iter().map(|engine| SearchPart { engine, done: AtomicBool::new(false) }).collect();
        Arc::new(Self { parts })
    }
}

#[uniffi::export]
impl MessageSearch {
    /// The next batch of results, newest first, or `None` when there are no more. A batch can be
    /// empty while a history walk is still going: ask again, and `coverage` says how far back it
    /// got. One account's search failing ends only its part, unless it's the only one.
    pub async fn next_batch(self: Arc<Self>) -> Result<Option<Vec<MessageHit>>> {
        let this = Arc::clone(&self);
        run(async move {
            let asking: Vec<&SearchPart> = this.parts.iter().filter(|p| !p.done.load(Ordering::Relaxed)).collect();
            if asking.is_empty() {
                return Ok(None);
            }
            let answers = futures_util::future::join_all(asking.iter().map(|p| p.engine.next_batch())).await;
            let mut hits = Vec::new();
            let mut failure = None;
            let mut answered = false;
            for (part, answer) in asking.iter().zip(answers) {
                match answer {
                    Ok(Some(found)) => {
                        answered = true;
                        hits.extend(found);
                    }
                    Ok(None) => part.done.store(true, Ordering::Relaxed),
                    Err(error) => {
                        warn!("One account's search failed: {error}");
                        part.done.store(true, Ordering::Relaxed);
                        failure.get_or_insert(error);
                    }
                }
            }
            let finished = this.parts.iter().all(|p| p.done.load(Ordering::Relaxed));
            if !answered && finished {
                // Alone, its failure is the search's; among others, it only ends its part.
                return match (failure, this.parts.len()) {
                    (Some(error), 1) => Err(error),
                    _ => Ok(None),
                };
            }
            MessageHit::rank(&mut hits);
            Ok(Some(hits))
        })
        .await
    }

    /// Stops the search: batches already asked for end early and send nothing more. Swift's task
    /// cancellation doesn't reach Rust, so the app calls this when the query changes.
    pub fn cancel(&self) {
        for part in &self.parts {
            part.engine.cancel();
        }
    }

    /// What the results so far cover, for the app to say. Across accounts, the server counts as
    /// asked when any account's was; only one conversation's search walks its history.
    pub async fn coverage(self: Arc<Self>) -> SearchCoverage {
        let this = Arc::clone(&self);
        run(async move {
            if let [only] = this.parts.as_slice() {
                return only.engine.coverage().await;
            }
            let mut merged = SearchCoverage::default();
            for part in &this.parts {
                merged.includes_server |= part.engine.coverage().await.includes_server;
            }
            merged
        })
        .await
    }
}

/// Whether the server can read a room's messages, so asking it to search there is worth the
/// term. Only a room known to be unencrypted: before its encryption state arrives, it's not.
fn server_can_read(room: &matrix_sdk::Room) -> bool {
    is_readable(room.encryption_state())
}

fn is_readable(state: matrix_sdk::EncryptionState) -> bool {
    matches!(state, matrix_sdk::EncryptionState::NotEncrypted)
}

#[cfg(test)]
mod tests {
    use matrix_sdk::EncryptionState;

    use super::*;

    fn text(words: &str) -> Body {
        Body::Text { text: words.to_owned() }
    }

    fn facts(body: &Body) -> Facts {
        Facts::of(body, "@maya:x", false, 1_000)
    }

    fn query(words: &str, filters: SearchFilters) -> Query {
        Query::new(words, filters)
    }

    #[test]
    fn every_word_must_appear_ignoring_case_and_accents() {
        let message = facts(&text("Lunch at the Café on Friday?"));
        assert!(query("cafe friday", SearchFilters::default()).matches(&message));
        assert!(query("  LUNCH  ", SearchFilters::default()).matches(&message));
        assert!(!query("cafe saturday", SearchFilters::default()).matches(&message));
    }

    #[test]
    fn punctuation_and_curly_quotes_around_words_dont_count() {
        let message = facts(&text("Don’t forget: lunch at noon"));
        assert!(query("\"lunch\" noon?", SearchFilters::default()).matches(&message));
        assert!(query("don't", SearchFilters::default()).matches(&message));
        assert!(query("?!", SearchFilters::default()).is_empty());
    }

    #[test]
    fn what_the_index_or_server_found_must_have_every_word() {
        // The index matches any one word; the server stems. Neither decides for the app.
        let message = facts(&text("Is 7 too early for you, or should I book for 7:30?"));
        assert!(!query("I switched to a finer grind", SearchFilters::default()).matches(&message));
        let photos = SearchFilters { kinds: vec![MessageKind::Photo], ..SearchFilters::default() };
        assert!(!query("early", photos).matches(&message));
    }

    #[test]
    fn results_rank_by_answer_then_time() {
        let terms = Terms::new("finer grind");
        let hit = |words: &str, timestamp_ms| {
            let (text, score, snippet) = scored(&terms, words, None);
            MessageHit {
                account_id: AccountId::new_random(),
                room_id: "!r".into(),
                event_id: format!("${timestamp_ms}"),
                sender_id: "@maya:x".into(),
                sender_name: "Maya".into(),
                sender_avatar_url: None,
                is_own: false,
                body: Body::Text { text: text.clone() },
                text,
                timestamp_ms,
                score,
                snippet,
            }
        };
        let mut hits = vec![
            hit("grind it finer", 3),
            hit("I switched to a finer grind (#1)", 1),
            hit("I switched to a finer grind (#2)", 2),
        ];
        MessageHit::rank(&mut hits);
        let order: Vec<i64> = hits.iter().map(|h| h.timestamp_ms).collect();
        assert_eq!(order, vec![2, 1, 3]);
    }

    #[test]
    fn a_file_shows_its_caption_when_the_words_are_there_and_its_name_otherwise() {
        let terms = Terms::new("budget");
        assert_eq!(scored(&terms, "", Some("Q3 Budget.pdf")).0, "Q3 Budget.pdf");
        assert_eq!(scored(&terms, "the budget, finally", Some("q3.pdf")).0, "the budget, finally");
        assert_eq!(scored(&terms, "see attached", Some("Budget.pdf")).0, "Budget.pdf");
        assert_eq!(scored(&Terms::new("attached"), "see attached", Some("Budget.pdf")).0, "see attached");
    }

    #[test]
    fn only_filters_the_server_cant_apply_need_the_walk() {
        let from = SearchFilters { senders: vec!["@maya:x".into()], ..SearchFilters::default() };
        assert!(!query("lunch", from).needs_walk());
        let dated = SearchFilters { before_ms: Some(1), ..SearchFilters::default() };
        assert!(query("lunch", dated).needs_walk());
    }

    #[test]
    fn a_files_name_counts_as_its_words() {
        let file = facts(&Body::File { name: "Q3 Budget.pdf".to_owned(), caption: None });
        assert!(query("budget", SearchFilters::default()).matches(&file));
    }

    #[test]
    fn a_filter_alone_matches_media_without_words() {
        let photos = SearchFilters { kinds: vec![MessageKind::Photo], ..SearchFilters::default() };
        assert!(query("", photos.clone()).matches(&facts(&Body::Image { caption: None })));
        assert!(query("", photos.clone()).matches(&facts(&Body::Gallery { count: 3 })));
        assert!(!query("", photos.clone()).matches(&facts(&Body::Video { caption: None })));
        assert!(!query("", photos).matches(&facts(&text("a photo, honestly"))));
    }

    #[test]
    fn kinds_are_any_of_and_links_come_from_the_words() {
        let links_or_files =
            SearchFilters { kinds: vec![MessageKind::Link, MessageKind::File], ..SearchFilters::default() };
        assert!(query("", links_or_files.clone()).matches(&facts(&text("see https://example.org/a"))));
        assert!(query("", links_or_files.clone()).matches(&facts(&text("www.example.org"))));
        assert!(query("", links_or_files.clone()).matches(&facts(&Body::File { name: "a".into(), caption: None })));
        assert!(!query("", links_or_files).matches(&facts(&text("http is a protocol"))));
        let audio = SearchFilters { kinds: vec![MessageKind::Audio], ..SearchFilters::default() };
        assert!(query("", audio).matches(&facts(&Body::Voice)));
    }

    #[test]
    fn senders_mentions_and_dates_narrow_together() {
        let message = Facts::of(&text("ping"), "@maya:x", true, 5_000);
        let from = |ids: &[&str]| SearchFilters {
            senders: ids.iter().map(|s| (*s).to_owned()).collect(),
            ..SearchFilters::default()
        };
        assert!(query("ping", from(&["@sam:x", "@maya:x"])).matches(&message));
        assert!(!query("ping", from(&["@sam:x"])).matches(&message));

        let mentions = SearchFilters { mentions_me: true, ..SearchFilters::default() };
        assert!(query("", mentions.clone()).matches(&message));
        assert!(!query("", mentions).matches(&Facts::of(&text("ping"), "@maya:x", false, 5_000)));

        let window = |after, before| SearchFilters { after_ms: after, before_ms: before, ..SearchFilters::default() };
        assert!(query("", window(Some(5_000), Some(5_001))).matches(&message));
        assert!(!query("", window(Some(5_001), None)).matches(&message));
        assert!(!query("", window(None, Some(5_000))).matches(&message));
    }

    #[test]
    fn nothing_to_look_for_is_empty() {
        assert!(query("  ", SearchFilters::default()).is_empty());
        assert!(!query("", SearchFilters { mentions_me: true, ..SearchFilters::default() }).is_empty());
    }

    #[test]
    fn only_rooms_known_to_be_unencrypted_go_to_the_server() {
        assert!(is_readable(EncryptionState::NotEncrypted));
        assert!(!is_readable(EncryptionState::Encrypted));
        assert!(!is_readable(EncryptionState::Unknown));
    }
}
