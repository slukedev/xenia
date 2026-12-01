//! The lists the app draws, worked out on the core's runtime whenever an account's list, the
//! query, the accounts' order or the categories change, and sent as what changed.

use std::{collections::HashMap, sync::Arc, time::Duration};

use tokio::sync::Notify;

use super::MessengerListener;
use crate::{
    ids::AccountId,
    lists::{ListQuery, ListState, Slots, Source, compute},
    models::ConversationSummary,
    organize::Category,
    runtime::TaskGuard,
    sync::MutexExt,
};

/// How long to gather updates from the accounts before working the lists out: under a frame.
/// The accounts coalesce their own updates first, so this mostly merges several accounts'.
const COALESCE: Duration = Duration::from_millis(16);
/// Between changes nobody asked for (messages arriving, a sync catching up), at least this:
/// a burst redraws a few times a second instead of every frame. A change after a quiet moment
/// still goes out at once, and a new query always does.
const MIN_INTERVAL: Duration = Duration::from_millis(250);

/// One account as the lists see it.
#[derive(Clone)]
struct Input {
    conversations: Arc<Vec<ConversationSummary>>,
    is_loaded: bool,
}

#[derive(Default)]
struct State {
    /// The accounts in order, each with its category.
    layout: Vec<(AccountId, Option<String>)>,
    categories: Vec<Category>,
    inputs: HashMap<AccountId, Input>,
    query: ListQuery,
    revision: u64,
    current: Option<Arc<ListState>>,
    slots: Slots,
}

pub(crate) struct ListHub {
    state: std::sync::Mutex<State>,
    /// Held from working a state out until the listener has it, so states arrive in revision
    /// order; `state` itself is free meanwhile, for `current`.
    publishing: std::sync::Mutex<()>,
    dirty: Arc<Notify>,
    listener: Arc<dyn MessengerListener>,
}

impl ListHub {
    pub(crate) fn new(listener: Arc<dyn MessengerListener>) -> Arc<Self> {
        Arc::new(Self {
            state: std::sync::Mutex::default(),
            publishing: std::sync::Mutex::new(()),
            dirty: Arc::new(Notify::new()),
            listener,
        })
    }

    /// Publishes, a moment after anything changes, for as long as the guard lives.
    pub(crate) fn start(self: &Arc<Self>) -> TaskGuard {
        let hub = Arc::downgrade(self);
        let dirty = Arc::clone(&self.dirty);
        TaskGuard::spawn(async move {
            let mut last: Option<tokio::time::Instant> = None;
            loop {
                dirty.notified().await;
                let soonest = tokio::time::Instant::now() + COALESCE;
                tokio::time::sleep_until(last.map_or(soonest, |last| soonest.max(last + MIN_INTERVAL))).await;
                let Some(hub) = hub.upgrade() else { break };
                hub.publish();
                last = Some(tokio::time::Instant::now());
            }
        })
    }

    /// An account's latest list.
    pub(crate) fn update(&self, account: &AccountId, conversations: Arc<Vec<ConversationSummary>>, is_loaded: bool) {
        self.state.locked().inputs.insert(account.clone(), Input { conversations, is_loaded });
        self.dirty.notify_one();
    }

    /// An account that isn't signed in: nothing to list, and nothing to wait for.
    pub(crate) fn clear(&self, account: &AccountId) {
        self.update(account, Arc::default(), true);
    }

    /// The accounts (in order, each with its category) and the categories, as they are now.
    pub(crate) fn set_layout(&self, layout: Vec<(AccountId, Option<String>)>, categories: Vec<Category>) {
        {
            let mut state = self.state.locked();
            state.inputs.retain(|id, _| layout.iter().any(|(a, _)| a == id));
            state.layout = layout;
            state.categories = categories;
        }
        self.dirty.notify_one();
    }

    /// Works the lists out for a new query and sends them now.
    pub(crate) fn set_query(&self, query: ListQuery) {
        self.state.locked().query = query;
        self.publish();
    }

    /// The lists as last sent, or worked out now if none were yet.
    pub(crate) fn current(&self) -> Arc<ListState> {
        let mut state = self.state.locked();
        if let Some(current) = &state.current {
            return Arc::clone(current);
        }
        let computed = Arc::new(Self::compute(&state));
        state.current = Some(Arc::clone(&computed));
        computed
    }

    fn compute(state: &State) -> ListState {
        let empty = Input { conversations: Arc::default(), is_loaded: false };
        let inputs: Vec<(&AccountId, Option<&str>, &Input)> = state
            .layout
            .iter()
            .map(|(id, category)| (id, category.as_deref(), state.inputs.get(id).unwrap_or(&empty)))
            .collect();
        let sources: Vec<Source<'_>> = inputs
            .iter()
            .map(|(id, category, input)| Source {
                account_id: id,
                category_id: *category,
                conversations: input.conversations.as_slice(),
                is_loaded: input.is_loaded,
            })
            .collect();
        compute(&sources, &state.categories, &state.query)
    }

    /// Sends the lists if they differ from the last sent.
    pub(crate) fn publish(&self) {
        let _publishing = self.publishing.locked();
        let change = {
            let mut state = self.state.locked();
            let mut next = Self::compute(&state);
            if state.current.as_ref().is_some_and(|current| current.revision > 0 && current.same_lists(&next)) {
                return;
            }
            state.revision += 1;
            next.revision = state.revision;
            let change = state.slots.change(&next);
            state.current = Some(Arc::new(next));
            change
        };
        self.listener.on_lists_changed(change);
    }
}
