//! Search everywhere: conversations by name (from what the lists know), people in the accounts'
//! directories, and words in messages across accounts. Everything is worked out on the engine's
//! thread; a pause in typing starts the slower parts, and an answer to an older query is
//! dropped.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nsh_core::prelude::*;
use xenia_core::{
    AccountId, ConversationSummary, MessageHit, MessageSearch, Person, SearchFilters, SearchScope, normalize_for_search,
};

use crate::engine::{AppStore, Latest, spawn_in};

/// A pause in typing this long starts the slower searches.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// A search still going after this long says so: a fast one never flashes a spinner.
const PROGRESS_AFTER: Duration = Duration::from_millis(400);
/// Message results gathered before stopping.
const PAGE: usize = 30;
/// Batches in a row with nothing new before giving up on more.
const EMPTY_BATCHES: usize = 3;

/// Someone a directory found, with the account whose directory it was.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundPerson {
    pub account: AccountId,
    pub person: Person,
}

/// A room a server's public directory lists, with the account whose server it is.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundRoom {
    pub account: AccountId,
    pub room: xenia_core::DirectoryRoom,
}

/// What a search has found so far.
#[derive(Clone, Copy)]
pub struct SearchModel {
    store: AppStore,
    pub query: Signal<String>,
    pub conversations: Signal<Vec<ConversationSummary>>,
    pub people: Signal<Vec<FoundPerson>>,
    pub messages: Signal<Vec<MessageHit>>,
    pub rooms: Signal<Vec<FoundRoom>>,
    pub searching_people: Signal<bool>,
    pub searching_messages: Signal<bool>,
    /// The message search has run long enough to show that it is.
    pub shows_progress: Signal<bool>,
    pub messages_failed: Signal<bool>,
    names: Latest,
    directory: Latest,
    public: Latest,
    found: Latest,
    /// The pause before the slower searches, and the delay before the spinner.
    waits: Stored<Vec<Spawned<()>>>,
    /// The open message search, cancelled when the words change.
    open: Stored<Option<Arc<MessageSearch>>>,
    /// Stops the running job when the words change, while it is still gathering.
    job: Stored<Arc<Stopper>>,
    /// What shows the search: its waits belong to it, not to the effect run or handler that
    /// changed the words.
    owner: Owner,
}

impl SearchModel {
    /// A search owned by the current owner: closing what shows it stops everything.
    pub fn new(store: AppStore) -> Self {
        // Its signals live in a root of their own, which the cleanup below lets go after it has
        // read them: an owner's cleanups run after what it owns is gone.
        let owner = Owner::current();
        let (signals, model) = nsh_core::element::create_root(|| SearchModel {
            store,
            query: signal(String::new()),
            conversations: signal(Vec::new()),
            people: signal(Vec::new()),
            messages: signal(Vec::new()),
            rooms: signal(Vec::new()),
            searching_people: signal(false),
            searching_messages: signal(false),
            shows_progress: signal(false),
            messages_failed: signal(false),
            names: Latest::new(),
            directory: Latest::new(),
            public: Latest::new(),
            found: Latest::new(),
            waits: stored(Vec::new()),
            open: stored(None),
            job: stored(Arc::new(Stopper::default())),
            owner,
        });
        // Closed: the core stops reading history for it.
        cleanup(move || {
            if let Some(search) = model.open.with(Option::take) {
                search.cancel();
            }
            signals.dispose();
        });
        model
    }

    pub fn trimmed(&self) -> String {
        self.query.with(|q| q.trim().to_owned())
    }

    /// Nothing found and nothing still looking.
    pub fn is_empty_result(&self) -> bool {
        !self.trimmed().is_empty()
            && self.conversations.with(Vec::is_empty)
            && self.people.with(Vec::is_empty)
            && self.messages.with(Vec::is_empty)
            && self.rooms.with(Vec::is_empty)
            && !self.searching_people.get()
            && !self.searching_messages.get()
            && !self.messages_failed.get()
    }

    /// The words changed: names at once, the rest after a pause.
    pub fn set_query(&self, text: String) {
        if self.query.get_untracked() == text {
            return;
        }
        self.query.set(text);
        self.stop();
        let term = self.trimmed();
        let store = self.store;
        let model = *self;
        if term.is_empty() {
            self.conversations.set(Vec::new());
            self.clear_slow();
            return;
        }
        let directory = store.directory();
        let typed = term.clone();
        let reply = store.request(move |_| async move { matching(&directory.by_ref, &typed) });
        self.names.apply(reply, move |answer| {
            if let Ok(found) = answer {
                model.conversations.set(found);
            }
        });
        if term.chars().count() < 2 {
            self.clear_slow();
            return;
        }
        self.messages.set(Vec::new());
        self.messages_failed.set(false);
        self.searching_people.set(true);
        self.searching_messages.set(true);
        let wait = spawn_in(self.owner, async move {
            timer(DEBOUNCE).await;
            model.run_slow(term);
        });
        let progress = spawn_in(self.owner, async move {
            timer(PROGRESS_AFTER).await;
            if model.searching_messages.get_untracked() {
                model.shows_progress.set(true);
            }
        });
        self.waits.with(|w| {
            w.push(wait);
            w.push(progress);
        });
    }

    fn run_slow(&self, term: String) {
        let store = self.store;
        let model = *self;
        let accounts = store.signed_in_accounts();
        let people_accounts: Vec<AccountId> =
            accounts.iter().filter(|a| a.capabilities.people_search).map(|a| a.id.clone()).collect();
        let known: Vec<(AccountId, String)> = store
            .directory()
            .by_ref
            .values()
            .filter_map(|c| c.dm_user_id.clone().map(|u| (c.account_id.clone(), u)))
            .collect();
        let typed = term.clone();
        let people = store.request(move |m| async move {
            let mut found = Vec::new();
            for account in people_accounts {
                if let Ok(list) = m.search_people(account.clone(), typed.clone()).await {
                    found.extend(
                        list.into_iter()
                            .filter(|p| !known.iter().any(|(a, u)| *a == account && *u == p.user_id))
                            .map(|person| FoundPerson { account: account.clone(), person }),
                    );
                }
            }
            found
        });
        self.directory.apply(people, move |answer| {
            model.people.set(answer.unwrap_or_default());
            model.searching_people.set(false);
        });
        let directories = crate::screens::rooms::directory_accounts(store);
        let looked_up = term.clone();
        let rooms = store.request(move |m| async move {
            let mut found = Vec::new();
            for account in directories {
                let Some(matrix) = m.matrix(account.clone()) else { continue };
                if let Ok(list) = matrix.public_rooms(looked_up.clone()).await {
                    found.extend(
                        list.into_iter()
                            .filter(|r| !r.is_joined)
                            .take(5)
                            .map(|room| FoundRoom { account: account.clone(), room }),
                    );
                }
            }
            found
        });
        self.public.apply(rooms, move |answer| model.rooms.set(answer.unwrap_or_default()));
        let searchable: Vec<AccountId> =
            accounts.iter().filter(|a| a.capabilities.message_search).map(|a| a.id.clone()).collect();
        if searchable.is_empty() {
            self.searching_messages.set(false);
            self.shows_progress.set(false);
            return;
        }
        let job = Arc::new(Stopper::default());
        self.job.replace(Arc::clone(&job));
        let messages = store.call(move |m| async move {
            let search = m
                .search_messages(
                    term,
                    SearchScope::Accounts { accounts: searchable, kind: None },
                    SearchFilters::default(),
                )
                .await?;
            job.hold(&search);
            let hits = gather(&search, &job).await?;
            Ok((search, hits))
        });
        self.found.apply(messages, move |answer| {
            match answer {
                Ok((search, hits)) => {
                    model.open.replace(Some(search));
                    model.messages.set(hits);
                }
                Err(_) => model.messages_failed.set(true),
            }
            model.searching_messages.set(false);
            model.shows_progress.set(false);
        });
    }

    fn clear_slow(&self) {
        self.people.set(Vec::new());
        self.rooms.set(Vec::new());
        self.messages.set(Vec::new());
        self.messages_failed.set(false);
        self.searching_people.set(false);
        self.searching_messages.set(false);
        self.shows_progress.set(false);
    }

    /// Drops whatever is in flight: its answers won't be applied, and the core stops reading.
    fn stop(&self) {
        if let Some(job) = self.job.try_with(|j| Arc::clone(j)) {
            job.stop();
        }
        if let Some(waits) = self.waits.try_with(std::mem::take) {
            for wait in waits {
                wait.cancel();
            }
        }
        self.directory.cancel();
        self.public.cancel();
        self.found.cancel();
        if let Some(Some(search)) = self.open.try_with(Option::take) {
            drop(self.store.request(move |_| async move { search.cancel() }));
        }
    }
}

/// Stops a message search job from the UI thread at once: the job checks it between batches, and
/// the core search it holds is cancelled (its batches in flight end early), whichever of the two
/// happens first.
#[derive(Default)]
pub struct Stopper {
    stopped: AtomicBool,
    search: Mutex<Option<Arc<MessageSearch>>>,
}

impl Stopper {
    /// The job started `search`; cancelled at once when the job was stopped already.
    pub fn hold(&self, search: &Arc<MessageSearch>) {
        if let Ok(mut held) = self.search.lock() {
            *held = Some(Arc::clone(search));
        }
        if self.is_stopped() {
            search.cancel();
        }
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(search) = self.search.lock().ok().and_then(|mut held| held.take()) {
            search.cancel();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

/// The first page of `search`'s hits, best first; ends early once `stopped` is set.
async fn gather(search: &Arc<MessageSearch>, job: &Stopper) -> Result<Vec<MessageHit>, xenia_core::XeniaError> {
    let mut hits: Vec<MessageHit> = Vec::new();
    let mut empty = 0;
    while hits.len() < PAGE && empty < EMPTY_BATCHES && !job.is_stopped() {
        match Arc::clone(search).next_batch().await? {
            None => break,
            Some(batch) => {
                let fresh: Vec<MessageHit> = batch
                    .into_iter()
                    .filter(|h| !hits.iter().any(|o| o.account_id == h.account_id && o.event_id == h.event_id))
                    .collect();
                if fresh.is_empty() {
                    empty += 1;
                } else {
                    empty = 0;
                    hits.extend(fresh);
                }
            }
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(b.timestamp_ms.cmp(&a.timestamp_ms)));
    Ok(hits)
}

/// Conversations whose name, address or person holds the typed words, best named first.
pub fn matching(
    conversations: &std::collections::HashMap<xenia_core::ConversationRef, ConversationSummary>,
    term: &str,
) -> Vec<ConversationSummary> {
    let typed = normalize_for_search(term);
    if typed.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u8, ConversationSummary)> = conversations
        .values()
        .filter(|c| {
            !c.is_invite
                && [Some(&c.name), c.alias.as_ref(), c.dm_user_id.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|field| normalize_for_search(field).contains(&typed))
        })
        .map(|c| (rank(&normalize_for_search(&c.name), &typed), c.clone()))
        .collect();
    found.sort_by(|(ra, a), (rb, b)| ra.cmp(rb).then(b.timestamp_ms.cmp(&a.timestamp_ms)));
    found.into_iter().map(|(_, c)| c).collect()
}

/// The name itself, then names starting with the words, then a word in the name that does,
/// then the rest.
fn rank(name: &str, typed: &str) -> u8 {
    if name == typed {
        return 0;
    }
    if name.starts_with(typed) {
        return 1;
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if typed.split_whitespace().all(|t| words.iter().any(|w| w.starts_with(t))) {
        return 2;
    }
    3
}

#[cfg(test)]
mod tests {
    use super::{Stopper, rank};

    #[test]
    fn a_stopped_job_stays_stopped() {
        let job = Stopper::default();
        assert!(!job.is_stopped());
        job.stop();
        assert!(job.is_stopped());
        job.stop();
        assert!(job.is_stopped());
    }

    #[test]
    fn names_rank_by_how_well_they_answer() {
        assert_eq!(rank("maya", "maya"), 0);
        assert_eq!(rank("maya okafor", "maya"), 1);
        assert_eq!(rank("design team", "team"), 2);
        assert_eq!(rank("teamwork", "work"), 3);
    }
}
