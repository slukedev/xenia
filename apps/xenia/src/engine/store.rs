//! The app's state on the UI thread: signals mirrored from the core, and the actions screens
//! call. Every action returns at once; the work goes to the engine's thread, and what it changes
//! comes back through the core's reports.

use std::{collections::HashMap, future::Future, sync::Arc, time::Duration};

use nsh_core::prelude::*;
use tokio::sync::{mpsc, oneshot};
use xenia_core::{
    AccountAppearance, AccountCredentials, AccountId, AccountInfo, AccountState, ConnectionState, ConversationRef,
    ConversationSummary, EncryptionStatus, IncomingMessage, ListFilter, ListQuery, Messenger, NotificationContext,
    NotificationMode, OrganizeMode, OrganizeSettings, Scope, UnreadKind, VerificationPeer, XeniaError,
};

use super::{
    bridge::{Bridge, Event, Job},
    errors::{ActionError, EngineStatus, StartError},
    lists::{Directory, DirectoryChanges, ListSource, ListView, Lists, PendingChange, Shared, plain_query},
    request::Reply,
};

/// Where the app is, for the root to choose its screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Opening the saved accounts.
    Launching,
    /// No accounts on this device.
    Welcome,
    /// At least one account (each may still be restoring).
    Ready,
    /// The app can't run here; the error says why.
    Failed(StartError),
}

/// A value with its place in the order it arrived, so a reader can tell new from seen.
#[derive(Debug, Clone, PartialEq)]
pub struct Numbered<T> {
    pub seq: u64,
    pub value: T,
}

/// Someone asked this device to verify, on one of its accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationRequest {
    pub account_id: AccountId,
    pub peer: VerificationPeer,
}

/// A conversation as drawn: the core's summary with what's been done to it since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShownConversation {
    pub is_unread: bool,
    pub unread_kind: UnreadKind,
    pub is_pinned: bool,
    pub is_muted: bool,
}

/// How many incoming messages are kept for readers that haven't caught up.
const INCOMING_KEPT: usize = 64;
/// A change done on the server that the lists never confirm goes after this, so the core's word
/// wins in the end.
const SETTLE_AFTER: Duration = Duration::from_secs(5);
/// A connection coming up says nothing for this long, so a normal launch doesn't flash.
const CONNECTING_QUIET: Duration = Duration::from_secs(2);

/// The app's state, one per surface, made by the root and read through [`app_store`].
/// `Copy`: closures and rows capture it as they do a signal.
#[derive(Clone, Copy)]
pub struct AppStore {
    owner: Owner,
    bridge: Stored<Arc<Bridge>>,
    status: Signal<EngineStatus>,
    accounts: Signal<Shared<Vec<AccountInfo>>>,
    organize: Signal<OrganizeSettings>,
    lists: Signal<Shared<Lists>>,
    directory: Signal<Shared<Directory>>,
    list_changes: Signal<Shared<DirectoryChanges>>,
    query: Signal<ListQuery>,
    requested_query: Stored<Option<ListQuery>>,
    pending: Signal<Shared<HashMap<ConversationRef, PendingChange>>>,
    /// The changes `pending` merges, one per action, so a failed one goes back alone.
    pending_parts: Stored<HashMap<ConversationRef, Vec<PendingPart>>>,
    settling: Stored<HashMap<ConversationRef, nsh_core::time::Instant>>,
    encryption: Signal<Shared<HashMap<AccountId, EncryptionStatus>>>,
    notices: Signal<Shared<HashMap<AccountId, ConnectionState>>>,
    notice_timers: Stored<HashMap<AccountId, Spawned<()>>>,
    verification: Signal<Option<VerificationRequest>>,
    incoming: Signal<Shared<Vec<Numbered<IncomingMessage>>>>,
    error: Signal<Option<Numbered<ActionError>>>,
    seq: Stored<u64>,
    /// The newest organize change asked for; older answers don't replace what it shows.
    organize_request: Stored<u64>,
    open_conversation: Signal<Option<ConversationRef>>,
    is_active: Signal<bool>,
    rooms_notify_for_all: Signal<bool>,
}

#[derive(Debug, Clone)]
struct PendingPart {
    id: u64,
    change: PendingChange,
    answered: bool,
}

impl PendingPart {
    fn merged(parts: &[PendingPart]) -> PendingChange {
        parts.iter().fold(PendingChange::default(), |merged, part| merged.merged(&part.change))
    }
}

/// The store the root provided. Call while building (in a component body), never in a listener
/// or task, and keep the `Copy` handle it returns.
pub fn app_store() -> AppStore {
    use_context::<AppStore>().unwrap_or_else(|| panic!("the root provides the AppStore before its children"))
}

impl AppStore {
    /// The store for `bridge`, owned by the current owner (the root), which it subscribes to the
    /// engine's reports. Provides itself as context.
    pub fn new(bridge: Arc<Bridge>) -> Self {
        let store = Self {
            owner: Owner::current(),
            bridge: stored(Arc::clone(&bridge)),
            status: signal(EngineStatus::Starting),
            accounts: signal(Shared::new(Vec::new())),
            organize: signal(OrganizeSettings::default()),
            lists: signal(Shared::new(Lists::default())),
            directory: signal(Shared::new(Directory::default())),
            list_changes: signal(Shared::new(DirectoryChanges::default())),
            query: signal(plain_query()),
            requested_query: stored(None),
            pending: signal(Shared::new(HashMap::new())),
            pending_parts: stored(HashMap::new()),
            settling: stored(HashMap::new()),
            encryption: signal(Shared::new(HashMap::new())),
            notices: signal(Shared::new(HashMap::new())),
            notice_timers: stored(HashMap::new()),
            verification: signal(None),
            incoming: signal(Shared::new(Vec::new())),
            error: signal(None),
            seq: stored(0),
            organize_request: stored(0),
            open_conversation: signal(None),
            is_active: signal(true),
            rooms_notify_for_all: signal(false),
        };
        provide_context(store);
        let (sender, events) = mpsc::unbounded_channel();
        bridge.subscribe(sender);
        store.pump(events);
        store
    }

    // MARK: Reading (tracked: call in bindings, `computed` or effects)

    pub fn status(&self) -> EngineStatus {
        self.status.get()
    }

    pub fn phase(&self) -> Phase {
        match self.status.get() {
            EngineStatus::Failed(error) => Phase::Failed(error),
            status => {
                if self.accounts.with(|a| !a.is_empty()) {
                    Phase::Ready
                } else if status == EngineStatus::Ready {
                    Phase::Welcome
                } else {
                    Phase::Launching
                }
            }
        }
    }

    /// Every account, in the person's order.
    pub fn accounts(&self) -> Shared<Vec<AccountInfo>> {
        self.accounts.get()
    }

    pub fn account(&self, id: &AccountId) -> Option<AccountInfo> {
        self.accounts.with(|a| a.iter().find(|a| a.id == *id).cloned())
    }

    pub fn signed_in_accounts(&self) -> Vec<AccountInfo> {
        self.accounts.with(|a| a.iter().filter(|a| a.state == AccountState::SignedIn).cloned().collect())
    }

    /// With several accounts, rows wear their account's badge and composers name the account.
    pub fn has_several_accounts(&self) -> bool {
        self.accounts.with(|a| a.len() > 1)
    }

    /// The accounts a list draws from.
    pub fn accounts_in(&self, source: &ListSource) -> Vec<AccountInfo> {
        self.accounts.with(|accounts| {
            accounts
                .iter()
                .filter(|a| match source {
                    ListSource::Together => true,
                    ListSource::Account(id) => a.id == *id,
                    ListSource::Category(id) => a.category_id.as_deref() == Some(id.as_str()),
                })
                .cloned()
                .collect()
        })
    }

    pub fn organize(&self) -> OrganizeSettings {
        self.organize.get()
    }

    /// Every list as the core last sent them.
    pub fn lists(&self) -> Shared<Lists> {
        self.lists.get()
    }

    /// One list. Read it in a `computed` so a screen wakes only when its own list changes:
    /// unchanged lists keep their allocation.
    pub fn list(&self, source: &ListSource) -> ListView {
        self.lists.with(|lists| lists.get(source))
    }

    /// Every account's first full list has arrived.
    pub fn lists_loaded(&self) -> bool {
        self.lists.with(|l| l.is_loaded)
    }

    /// What the lists show, as the filter menu last chose (shown at once, before the core's lists
    /// for it arrive).
    pub fn query(&self) -> ListQuery {
        self.query.get()
    }

    /// Every conversation the lists have shown, by reference.
    pub fn directory(&self) -> Shared<Directory> {
        self.directory.get()
    }

    pub fn conversation(&self, conversation: &ConversationRef) -> Option<ConversationSummary> {
        self.directory.with(|d| d.by_ref.get(conversation).cloned())
    }

    /// What the last lists changed: conversations read meanwhile take their notifications away.
    pub fn list_changes(&self) -> Shared<DirectoryChanges> {
        self.list_changes.get()
    }

    /// A change shown before the core confirmed it.
    pub fn pending(&self, conversation: &ConversationRef) -> Option<PendingChange> {
        self.pending.with(|p| p.get(conversation).cloned())
    }

    /// `summary` with what's been done to it since the core listed it.
    pub fn shown(&self, summary: &ConversationSummary) -> ShownConversation {
        let reference = super::lists::reference(summary);
        let Some(change) = self.pending(&reference) else {
            return ShownConversation {
                is_unread: summary.is_unread,
                unread_kind: summary.unread_kind,
                is_pinned: summary.is_pinned,
                is_muted: summary.is_muted,
            };
        };
        let is_unread = change.is_unread.unwrap_or(summary.is_unread);
        let unread_kind = match (is_unread, summary.unread_kind) {
            (false, _) => UnreadKind::None,
            (true, UnreadKind::None) => UnreadKind::Unread,
            (true, kind) => kind,
        };
        ShownConversation {
            is_unread,
            unread_kind,
            is_pinned: change.is_pinned.unwrap_or(summary.is_pinned),
            is_muted: change.is_muted.unwrap_or(summary.is_muted),
        }
    }

    /// An account's chat backup and this device's verification, once its engine has said.
    pub fn encryption(&self, account: &AccountId) -> Option<EncryptionStatus> {
        self.encryption.with(|e| e.get(account).copied())
    }

    /// What the connection says for the accounts a list shows: the worst of them, and which
    /// account when it's only one of several.
    pub fn connection_notice(&self, source: &ListSource) -> Option<(ConnectionState, Option<AccountInfo>)> {
        let shown = self.accounts_in(source);
        let notices = self.notices.get();
        let troubled: Vec<(&AccountInfo, ConnectionState)> = shown
            .iter()
            .filter_map(|a| notices.get(&a.id).copied().filter(|s| *s != ConnectionState::Connected).map(|s| (a, s)))
            .collect();
        let (account, state) = troubled.iter().max_by_key(|(_, s)| severity(*s))?;
        let everyone = troubled.len() == shown.len();
        let name = (!everyone && self.has_several_accounts()).then(|| (*account).clone());
        Some((*state, name))
    }

    /// The verification someone asked for, until it's taken.
    pub fn verification(&self) -> Option<VerificationRequest> {
        self.verification.get()
    }

    /// Messages that deserve a notification, oldest first, the newest few kept. Readers remember
    /// the last `seq` they handled.
    pub fn incoming(&self) -> Shared<Vec<Numbered<IncomingMessage>>> {
        self.incoming.get()
    }

    /// The last action that failed, to show once.
    pub fn error(&self) -> Option<Numbered<ActionError>> {
        self.error.get()
    }

    pub fn open_conversation(&self) -> Option<ConversationRef> {
        self.open_conversation.get()
    }

    // MARK: Talking to the engine

    pub(crate) fn engine_options(&self) -> super::EngineOptions {
        self.bridge.with(|bridge| bridge.options())
    }

    /// Runs `work` with the Messenger on the engine's thread and answers with what it returns.
    /// For reads the store doesn't keep (members, a profile, search results). Pair it with
    /// [`super::Latest`] when a newer request should win.
    pub fn request<T, F, Fut>(&self, work: F) -> Reply<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Messenger>) -> Fut + Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
    {
        self.send(None, move |m| async move { Ok(work(m).await) })
    }

    /// [`Self::request`] for the core's fallible calls.
    pub fn call<T, F, Fut>(&self, work: F) -> Reply<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Messenger>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, XeniaError>> + Send + 'static,
    {
        self.send(None, move |m| async move { work(m).await.map_err(ActionError::from) })
    }

    /// [`Self::call`] once `account` has finished restoring; an account signed out or removed
    /// meanwhile answers with why, and the work never runs on another account.
    pub fn call_for<T, F, Fut>(&self, account: AccountId, work: F) -> Reply<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Messenger>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, XeniaError>> + Send + 'static,
    {
        self.send(Some(account), move |m| async move { work(m).await.map_err(ActionError::from) })
    }

    /// Work whose answer nobody waits for: it runs all the same.
    fn post<T, F, Fut>(&self, work: F)
    where
        T: Send + 'static,
        F: FnOnce(Arc<Messenger>) -> Fut + Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
    {
        drop(self.request(work));
    }

    fn send<T, F, Fut>(&self, account: Option<AccountId>, work: F) -> Reply<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Messenger>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, ActionError>> + Send + 'static,
    {
        let (answer, reply) = oneshot::channel();
        let job: Job = Box::new(move |messenger| {
            Box::pin(async move {
                let result = match messenger {
                    Ok(messenger) => work(messenger).await,
                    Err(error) => Err(error),
                };
                let _ = answer.send(result);
            })
        });
        self.bridge.with(|bridge| bridge.run(account, job));
        Reply(reply)
    }

    /// Applies `reply` on the UI thread when it comes, under the store's owner: a screen that
    /// closes meanwhile doesn't stop a revert.
    fn then<T: 'static>(&self, reply: Reply<T>, apply: impl FnOnce(&AppStore, Result<T, ActionError>) + 'static) {
        let store = *self;
        self.owner.run(|| {
            spawn(async move {
                let answer = reply.await;
                apply(&store, answer);
            });
        });
    }

    /// Shows `error` once.
    pub fn present(&self, error: ActionError) {
        let seq = self.next_seq();
        self.error.set(Some(Numbered { seq, value: error }));
    }

    pub fn dismiss_error(&self) {
        self.error.set(None);
    }

    fn next_seq(&self) -> u64 {
        self.seq.with(|s| {
            *s += 1;
            *s
        })
    }

    // MARK: Accounts

    /// Adds an account and signs in. The form awaits the reply for its own pending and error
    /// states; nothing is saved unless it succeeds.
    pub fn add_account(
        &self,
        credentials: AccountCredentials,
        appearance: Option<AccountAppearance>,
    ) -> Reply<AccountInfo> {
        let appearance = appearance.unwrap_or_else(|| self.appearance_for_new());
        self.call(move |m| async move { m.add_account(credentials, appearance).await })
    }

    /// A new account's look: its own color, not one another account already wears.
    pub fn appearance_for_new(&self) -> AccountAppearance {
        let count = xenia_core::AVATAR_COLOR_COUNT;
        let used: Vec<u32> = self.accounts.with_untracked(|a| a.iter().map(|a| a.color % count).collect());
        let color = (0..count).find(|c| !used.contains(c)).unwrap_or(used.len() as u32 % count);
        AccountAppearance { name: String::new(), color, symbol: String::new() }
    }

    pub fn sign_in_again(&self, account: AccountId, credentials: AccountCredentials) -> Reply<AccountInfo> {
        self.call(move |m| async move { m.sign_in_again(account, credentials).await })
    }

    /// Signs out on the server and removes the account and its files from this device.
    pub fn remove_account(&self, account: AccountId) -> Reply<()> {
        self.call(move |m| async move { m.remove_account(account).await })
    }

    /// Renames or recolors an account: shown at once, put back if the core refuses.
    pub fn update_account(&self, account: AccountId, appearance: AccountAppearance) {
        let Some(before) = self.accounts.with_untracked(|a| a.iter().find(|a| a.id == account).cloned()) else {
            return;
        };
        self.replace_account(with_appearance(&before, &appearance));
        let reply = self.call(move |m| async move { m.update_account(account, appearance).await });
        self.then(reply, move |store, answer| {
            if let Err(error) = answer {
                store.replace_account(before);
                store.present(error);
            }
        });
    }

    /// Puts the accounts in this order: shown at once.
    pub fn reorder_accounts(&self, order: Vec<AccountId>) {
        let mut accounts = self.accounts.with_untracked(|a| (**a).clone());
        accounts.sort_by_key(|a| order.iter().position(|id| *id == a.id).unwrap_or(usize::MAX));
        self.accounts.set(Shared::new(accounts));
        self.post(move |m| async move { m.reorder_accounts(order).await });
    }

    fn replace_account(&self, account: AccountInfo) {
        let mut accounts = self.accounts.with_untracked(|a| (**a).clone());
        if let Some(slot) = accounts.iter_mut().find(|a| a.id == account.id) {
            *slot = account;
            self.accounts.set(Shared::new(accounts));
        }
    }

    // MARK: Organizing

    pub fn set_organize_mode(&self, mode: OrganizeMode) {
        let before = self.organize.get_untracked();
        if before.mode == mode {
            return;
        }
        self.organize.set(OrganizeSettings { mode, categories: before.categories.clone() });
        self.organize_change(before, move |m| async move { m.set_organize_mode(mode).await });
    }

    /// Puts an account in a category, or none: shown at once.
    pub fn set_account_category(&self, account: AccountId, category: Option<String>) {
        let Some(before) = self.accounts.with_untracked(|a| a.iter().find(|a| a.id == account).cloned()) else {
            return;
        };
        if before.category_id == category {
            return;
        }
        self.replace_account(AccountInfo { category_id: category.clone(), ..before.clone() });
        let reply = self.call(move |m| async move { m.set_account_category(account, category).await });
        self.then(reply, move |store, answer| {
            if let Err(error) = answer {
                store.replace_account(before);
                store.present(error);
            }
        });
    }

    /// Any other change to the categories (add, rename, remove, reorder), with the settings it
    /// shows meanwhile. The core's answer replaces them; a refusal puts the old ones back.
    pub fn change_organize<F, Fut>(&self, shown: OrganizeSettings, work: F)
    where
        F: FnOnce(Arc<Messenger>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<OrganizeSettings, XeniaError>> + Send + 'static,
    {
        let before = self.organize.get_untracked();
        self.organize.set(shown);
        self.organize_change(before, work);
    }

    fn organize_change<F, Fut>(&self, before: OrganizeSettings, work: F)
    where
        F: FnOnce(Arc<Messenger>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<OrganizeSettings, XeniaError>> + Send + 'static,
    {
        // Accounts whose category went come back through the core's own report, in order.
        let request = self.organize_request.with(|r| {
            *r += 1;
            *r
        });
        let reply = self.call(work);
        self.then(reply, move |store, answer| {
            let newest = store.organize_request.with(|r| *r == request);
            match answer {
                Ok(settings) if newest => store.organize.set(settings),
                Ok(_) => {}
                Err(error) => {
                    if newest {
                        store.organize.set(before);
                    }
                    store.present(error);
                }
            }
        });
    }

    // MARK: Lists

    /// Shows All, Unread, Pinned or Archived. The menu shows the choice at once; the core works
    /// the lists out and sends them.
    pub fn set_list_filter(&self, filter: ListFilter) {
        let query = ListQuery { filter, ..self.query.get_untracked() };
        self.set_query(query);
    }

    /// Only chats, only rooms, or both.
    pub fn set_list_kind(&self, kind: Option<Scope>) {
        let query = ListQuery { kind, ..self.query.get_untracked() };
        self.set_query(query);
    }

    /// Find as you type. The newest text wins; older ones are never worked out after it.
    pub fn set_list_text(&self, text: impl Into<String>) {
        let query = ListQuery { text: text.into(), ..self.query.get_untracked() };
        self.set_query(query);
    }

    fn set_query(&self, query: ListQuery) {
        if self.query.get_untracked() == query {
            return;
        }
        self.query.set(query.clone());
        self.requested_query.replace(Some(query.clone()));
        self.bridge.with(|b| b.set_query(query));
    }

    // MARK: Conversations from a list

    /// Marks read, or unread where the network keeps that mark. The dot changes at once.
    pub fn set_unread(&self, conversation: ConversationRef, unread: bool) {
        let can_mark_unread = self.account(&conversation.account_id).is_some_and(|a| a.capabilities.marked_unread);
        if unread && !can_mark_unread {
            return;
        }
        let target = conversation.clone();
        self.change(
            conversation,
            PendingChange { is_unread: Some(unread), ..Default::default() },
            move |m| async move {
                if can_mark_unread { m.set_marked_unread(target, unread).await } else { m.mark_read(target).await }
            },
        );
    }

    pub fn set_pinned(&self, conversation: ConversationRef, pinned: bool) {
        let target = conversation.clone();
        self.change(
            conversation,
            PendingChange { is_pinned: Some(pinned), ..Default::default() },
            move |m| async move { m.set_pinned(target, pinned).await },
        );
    }

    /// Archived conversations stay archived as messages arrive; unarchiving brings one back.
    pub fn set_archived(&self, conversation: ConversationRef, archived: bool) {
        let target = conversation.clone();
        let change = PendingChange { is_archived: Some(archived), ..Default::default() };
        self.change(conversation, change, move |m| async move { m.set_archived(target, archived).await });
    }

    pub fn set_notification_mode(&self, conversation: ConversationRef, mode: NotificationMode) {
        let target = conversation.clone();
        let change = PendingChange { is_muted: Some(mode == NotificationMode::Mute), ..Default::default() };
        self.change(conversation, change, move |m| async move { m.set_notification_mode(target, mode).await });
    }

    /// Leaves: the conversation leaves every list at once.
    pub fn leave(&self, conversation: ConversationRef) {
        if self.open_conversation.get_untracked().as_ref() == Some(&conversation) {
            self.set_open_conversation(None);
        }
        let target = conversation.clone();
        let change = PendingChange { is_leaving: true, ..Default::default() };
        self.change(conversation, change, move |m| async move { m.leave(target).await });
    }

    /// Every conversation of these accounts, or one kind of them.
    pub fn mark_all_read(&self, accounts: Vec<AccountId>, kind: Option<Scope>) {
        self.post(move |m| async move { m.mark_all_read(accounts, kind).await });
    }

    fn change<F, Fut>(&self, conversation: ConversationRef, change: PendingChange, work: F)
    where
        F: FnOnce(Arc<Messenger>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), XeniaError>> + Send + 'static,
    {
        let id = self.begin(&conversation, change);
        let reply = self.call_for(conversation.account_id.clone(), work);
        self.then(reply, move |store, answer| match answer {
            Ok(()) => {
                store.pending_parts.with(|parts| {
                    if let Some(part) = parts.get_mut(&conversation).and_then(|p| p.iter_mut().find(|p| p.id == id)) {
                        part.answered = true;
                    }
                });
                store.settle(&conversation);
            }
            Err(error) => {
                store.revert_part(&conversation, id);
                store.present(error);
            }
        });
    }

    fn begin(&self, conversation: &ConversationRef, change: PendingChange) -> u64 {
        let id = self.next_seq();
        let mut pending = self.pending.with_untracked(|p| (**p).clone());
        let merged = pending.remove(conversation).unwrap_or_default().merged(&change);
        pending.insert(conversation.clone(), merged);
        self.pending.set(Shared::new(pending));
        self.pending_parts.with(|parts| {
            parts.entry(conversation.clone()).or_default().push(PendingPart { id, change, answered: false });
        });
        self.settling.with(|s| s.remove(conversation));
        id
    }

    /// Takes back one failed change, keeping the others on the same conversation.
    fn revert_part(&self, conversation: &ConversationRef, id: u64) {
        let rest = self.pending_parts.with(|parts| {
            let list = parts.get_mut(conversation)?;
            list.retain(|p| p.id != id);
            if list.is_empty() {
                parts.remove(conversation);
                None
            } else {
                Some(list.clone())
            }
        });
        let Some(rest) = rest else {
            self.revert(conversation);
            return;
        };
        let merged = PendingPart::merged(&rest);
        let mut pending = self.pending.with_untracked(|p| (**p).clone());
        pending.insert(conversation.clone(), merged);
        self.pending.set(Shared::new(pending));
        if rest.iter().all(|p| p.answered) {
            self.settle(conversation);
        }
    }

    fn settle(&self, conversation: &ConversationRef) {
        let Some(change) = self.pending(conversation) else { return };
        if change.is_shown_in(self.conversation_untracked(conversation).as_ref()) {
            self.revert(conversation);
        } else {
            self.settling.with(|s| s.insert(conversation.clone(), nsh_core::time::now()));
            let store = *self;
            self.owner.run(|| {
                set_timeout(SETTLE_AFTER, move || store.settle_pending());
            });
        }
    }

    fn revert(&self, conversation: &ConversationRef) {
        if self.pending.with_untracked(|p| p.contains_key(conversation)) {
            let mut pending = self.pending.with_untracked(|p| (**p).clone());
            pending.remove(conversation);
            self.pending.set(Shared::new(pending));
        }
        self.pending_parts.with(|parts| parts.remove(conversation));
        self.settling.with(|s| s.remove(conversation));
    }

    /// Settled changes the lists now show go; one never confirmed goes after a while.
    fn settle_pending(&self) {
        let settling: Vec<(ConversationRef, nsh_core::time::Instant)> =
            self.settling.with(|s| s.iter().map(|(r, t)| (r.clone(), *t)).collect());
        let now = nsh_core::time::now();
        for (conversation, since) in settling {
            let shown = self
                .pending
                .with_untracked(|p| p.get(&conversation).cloned())
                .is_none_or(|c| c.is_shown_in(self.conversation_untracked(&conversation).as_ref()));
            if shown || now.saturating_duration_since(since) >= SETTLE_AFTER {
                self.revert(&conversation);
            }
        }
    }

    fn conversation_untracked(&self, conversation: &ConversationRef) -> Option<ConversationSummary> {
        self.directory.with_untracked(|d| d.by_ref.get(conversation).cloned())
    }

    // MARK: Verification

    /// Takes the request someone made, for the verification screen to start.
    pub fn take_verification(&self) -> Option<VerificationRequest> {
        let request = self.verification.get_untracked();
        self.verification.set(None);
        request
    }

    // MARK: The app's situation

    /// The conversation on screen, if any: the core then banners only from another one.
    pub fn set_open_conversation(&self, conversation: Option<ConversationRef>) {
        self.open_conversation.set(conversation);
        self.push_notification_context();
    }

    /// Xenia is in front.
    pub fn set_active(&self, active: bool) {
        self.is_active.set(active);
        self.push_notification_context();
    }

    /// Groups notify for everything, or only mentions.
    pub fn set_rooms_notify_for_all(&self, all: bool) {
        self.rooms_notify_for_all.set(all);
        self.push_notification_context();
    }

    fn push_notification_context(&self) {
        let context = NotificationContext {
            is_active: self.is_active.get_untracked(),
            open_conversation: self.open_conversation.get_untracked(),
            rooms_notify_for_all: self.rooms_notify_for_all.get_untracked(),
        };
        self.post(move |m| async move { m.set_notification_context(context) });
    }

    pub fn set_send_read_receipts(&self, enabled: bool) {
        self.post(move |m| async move { m.set_send_read_receipts(enabled) });
    }

    pub fn set_show_membership_changes(&self, show: bool) {
        self.post(move |m| async move { m.set_show_membership_changes(show) });
    }

    /// The app went to the background where the system suspends it: sync stops cleanly first.
    pub fn pause(&self) {
        self.post(|m| async move { m.pause().await });
    }

    pub fn resume(&self) {
        self.post(|m| async move { m.resume().await });
    }

    /// The device's network changed, or it woke from sleep: every account reconnects now.
    pub fn network_changed(&self) {
        self.post(|m| async move { m.network_changed().await });
    }

    // MARK: Reports from the engine

    fn pump(&self, mut events: mpsc::UnboundedReceiver<Event>) {
        let store = *self;
        spawn(async move {
            while let Some(first) = events.recv().await {
                let mut ready = vec![first];
                while let Ok(more) = events.try_recv() {
                    ready.push(more);
                }
                batch(|| {
                    for event in coalesce(ready) {
                        store.apply(event);
                    }
                });
            }
        });
    }

    fn apply(&self, event: Event) {
        match event {
            Event::Status(status) => self.status.set(status),
            Event::Accounts(accounts) => self.apply_accounts(accounts),
            Event::Organize(settings) => self.organize.set(settings),
            Event::Lists { lists, directory, changes } => self.apply_lists(lists, directory, changes),
            Event::Incoming(message) => {
                let seq = self.next_seq();
                let mut kept = self.incoming.with_untracked(|i| (**i).clone());
                kept.push(Numbered { seq, value: message });
                let overflow = kept.len().saturating_sub(INCOMING_KEPT);
                kept.drain(..overflow);
                self.incoming.set(Shared::new(kept));
            }
            Event::Encryption(account, status) => {
                let mut all = self.encryption.with_untracked(|e| (**e).clone());
                if all.get(&account) != Some(&status) {
                    all.insert(account, status);
                    self.encryption.set(Shared::new(all));
                }
            }
            Event::Verification(account_id, peer) => {
                // One at a time: the other side can ask again.
                if self.verification.get_untracked().is_none() {
                    self.verification.set(Some(VerificationRequest { account_id, peer }));
                }
            }
        }
    }

    fn apply_accounts(&self, accounts: Arc<Vec<AccountInfo>>) {
        let before = self.accounts.get_untracked();
        let removed: Vec<AccountId> =
            before.iter().filter(|a| !accounts.iter().any(|n| n.id == a.id)).map(|a| a.id.clone()).collect();
        for account in accounts.iter() {
            self.apply_connection(account);
        }
        if !removed.is_empty() {
            self.forget(&removed);
        }
        if before.0.as_ref() != accounts.as_ref() {
            self.accounts.set(Shared(accounts));
        }
    }

    /// Accounts that went: what was theirs goes too.
    fn forget(&self, removed: &[AccountId]) {
        let mut encryption = self.encryption.with_untracked(|e| (**e).clone());
        let mut notices = self.notices.with_untracked(|n| (**n).clone());
        let mut pending = self.pending.with_untracked(|p| (**p).clone());
        for id in removed {
            encryption.remove(id);
            notices.remove(id);
            if let Some(timer) = self.notice_timers.with(|t| t.remove(id)) {
                timer.cancel();
            }
        }
        pending.retain(|r, _| !removed.contains(&r.account_id));
        self.pending_parts.with(|parts| parts.retain(|r, _| !removed.contains(&r.account_id)));
        self.encryption.set(Shared::new(encryption));
        self.notices.set(Shared::new(notices));
        self.pending.set(Shared::new(pending));
        if self.verification.get_untracked().is_some_and(|v| removed.contains(&v.account_id)) {
            self.verification.set(None);
        }
        if self.open_conversation.get_untracked().is_some_and(|c| removed.contains(&c.account_id)) {
            self.set_open_conversation(None);
        }
    }

    fn apply_connection(&self, account: &AccountInfo) {
        // A signed-out account isn't connecting; its banner says what to do instead.
        let state =
            if account.state == AccountState::SignedIn { account.connection } else { ConnectionState::Connected };
        let id = account.id.clone();
        if let Some(timer) = self.notice_timers.with(|t| t.remove(&id)) {
            timer.cancel();
        }
        let current = self.notices.with_untracked(|n| n.get(&id).copied()).unwrap_or(ConnectionState::Connected);
        if state == ConnectionState::Connecting && current == ConnectionState::Connected {
            let store = *self;
            let waiting = id.clone();
            let timer = self.owner.run(|| {
                set_timeout(CONNECTING_QUIET, move || {
                    store.notice_timers.with(|t| t.remove(&waiting));
                    let still = store.accounts.with_untracked(|a| {
                        a.iter().any(|a| a.id == waiting && a.connection == ConnectionState::Connecting)
                    });
                    if still {
                        store.set_notice(&waiting, ConnectionState::Connecting);
                    }
                })
            });
            self.notice_timers.with(|t| t.insert(id, timer));
        } else if current != state {
            self.set_notice(&id, state);
        }
    }

    fn set_notice(&self, account: &AccountId, state: ConnectionState) {
        let mut notices = self.notices.with_untracked(|n| (**n).clone());
        notices.insert(account.clone(), state);
        self.notices.set(Shared::new(notices));
    }

    fn apply_lists(&self, lists: Arc<Lists>, directory: Arc<Directory>, changes: DirectoryChanges) {
        let requested = self.requested_query.get();
        if requested.as_ref() == Some(&lists.query) {
            self.requested_query.replace(None);
        }
        if requested.is_none() || requested.as_ref() == Some(&lists.query) {
            self.query.set(lists.query.clone());
        }
        if !Arc::ptr_eq(&self.directory.get_untracked().0, &directory) {
            self.directory.set(Shared(directory));
        }
        self.lists.set(Shared(lists));
        if changes != DirectoryChanges::default() {
            self.list_changes.set(Shared::new(changes));
        }
        self.settle_pending();
    }
}

/// Lists that arrived together collapse into the newest, their changes merged; every other
/// report stays, in order.
fn coalesce(events: Vec<Event>) -> Vec<Event> {
    let mut out: Vec<Event> = Vec::with_capacity(events.len());
    for event in events {
        if let Event::Lists { lists, directory, changes } = event {
            if let Some(Event::Lists { lists: last_lists, directory: last_directory, changes: last_changes }) =
                out.last_mut()
            {
                last_changes.merge(changes, &directory);
                *last_lists = lists;
                *last_directory = directory;
                continue;
            }
            out.push(Event::Lists { lists, directory, changes });
        } else {
            out.push(event);
        }
    }
    out
}

fn severity(state: ConnectionState) -> u8 {
    match state {
        ConnectionState::Connected => 0,
        ConnectionState::Connecting => 1,
        ConnectionState::Offline => 2,
        ConnectionState::Error => 3,
    }
}

/// A copy with what the person chose, shown before the core confirms it.
fn with_appearance(account: &AccountInfo, appearance: &AccountAppearance) -> AccountInfo {
    let name = appearance.name.trim();
    let title = if name.is_empty() {
        account.display_name.clone().or_else(|| account.address.clone()).unwrap_or_else(|| account.title.clone())
    } else {
        name.to_owned()
    };
    AccountInfo {
        name: appearance.name.clone(),
        title,
        color: appearance.color,
        symbol: appearance.symbol.clone(),
        ..account.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(id: u64, change: PendingChange) -> PendingPart {
        PendingPart { id, change, answered: false }
    }

    #[test]
    fn a_failed_change_leaves_the_others_shown() {
        let pin = part(1, PendingChange { is_pinned: Some(true), ..Default::default() });
        let mute = part(2, PendingChange { is_muted: Some(true), ..Default::default() });
        let unpin = part(3, PendingChange { is_pinned: Some(false), ..Default::default() });
        let mut parts = vec![pin, mute, unpin];
        parts.retain(|p| p.id != 1);
        let shown = PendingPart::merged(&parts);
        assert_eq!(shown.is_pinned, Some(false), "the later unpin still shows");
        assert_eq!(shown.is_muted, Some(true));
        parts.retain(|p| p.id != 3);
        let shown = PendingPart::merged(&parts);
        assert_eq!(shown.is_pinned, None);
        assert_eq!(shown.is_muted, Some(true));
    }
}
