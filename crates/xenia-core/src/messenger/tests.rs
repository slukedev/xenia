//! The account layer against stand-in networks: routing by account, the lists across accounts,
//! adding and removing accounts, categories and push.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;

use super::*;
use crate::lists::ListState;
use crate::{
    accounts::{registry::REGISTRY_KEY, tests::Secrets},
    content::Body,
    ids::ConversationRef,
    lists::ListQuery,
    media::LinkPreview,
    models::{ListFilter, Member, NotificationMode, Person, Scope, SessionState, SignOutReason},
    network::{AccountEvents, PushTarget, SearchArea, SearchEngine, TimelineEngine},
    rooms::rules::tests::room,
    search::{MessageHit, SearchCoverage, SearchFilters, SearchScope},
    session::{LEGACY_SESSION_KEY, session_key},
    text::{ComposedMessage, EditableText},
    timeline::{Attachment, TimelineFocus, TimelineListener},
};

// MARK: A stand-in network

struct Fake {
    id: AccountId,
    secrets: Arc<dyn SecretStore>,
    events: Arc<dyn AccountEvents>,
    calls: Mutex<Vec<String>>,
    conversations: Mutex<Arc<Vec<crate::models::ConversationSummary>>>,
    pushes: Mutex<Vec<PushTarget>>,
    /// Registering for push fails, as with a server that doesn't answer.
    push_fails: std::sync::atomic::AtomicBool,
}

impl Fake {
    fn record(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn profile(&self) -> Account {
        Account {
            user_id: format!("@{}:example.org", &self.id.as_str()[34..]),
            display_name: None,
            avatar_url: None,
            device_id: "DEVICE".into(),
            homeserver: "https://example.org".into(),
        }
    }

    /// The network's list changes.
    fn show(&self, rooms: Vec<crate::models::ConversationSummary>) {
        let rooms: Vec<_> = rooms
            .into_iter()
            .map(|mut r| {
                r.account_id = self.id.clone();
                r.version = crate::lists::next_version();
                r
            })
            .collect();
        let rooms = Arc::new(rooms);
        *self.conversations.lock().unwrap() = Arc::clone(&rooms);
        self.events.on_rooms_changed(rooms, true);
    }
}

#[async_trait]
impl NetworkAccount for Fake {
    fn network(&self) -> Network {
        Network::Matrix
    }
    fn capabilities(&self) -> AccountCapabilities {
        crate::networks::matrix::CAPABILITIES
    }
    async fn sign_in(&self, credentials: AccountCredentials) -> Result<()> {
        let AccountCredentials::Matrix { password, .. } = credentials else { return Err(XeniaError::Unsupported) };
        if password == "wrong" {
            return Err(XeniaError::InvalidCredentials);
        }
        self.secrets.save(session_key(&self.id), "{}".into());
        self.events.on_session_changed(SessionState::SignedIn { account: self.profile() });
        Ok(())
    }
    async fn restore(&self) {
        self.record("restore");
        if crate::accounts::saved_session(self.secrets.as_ref(), &self.id).is_some()
            || self.secrets.load(session_key(&self.id)).is_some()
        {
            self.events.on_session_changed(SessionState::SignedIn { account: self.profile() });
        } else {
            self.events.on_session_changed(SessionState::SignedOut { reason: None });
        }
    }
    async fn sign_out(&self) {
        self.record("sign_out");
        self.secrets.delete(session_key(&self.id));
        self.events.on_session_changed(SessionState::SignedOut { reason: None });
    }
    async fn pause(&self) {
        self.record("pause");
    }
    async fn resume(&self) {
        self.record("resume");
    }
    fn conversations(&self) -> Arc<Vec<crate::models::ConversationSummary>> {
        Arc::clone(&self.conversations.lock().unwrap())
    }
    async fn storage_bytes(&self) -> u64 {
        10
    }
    async fn clear_media_cache(&self) -> Result<()> {
        Ok(())
    }
    async fn mark_read(&self, id: String) -> Result<()> {
        self.record(format!("mark_read {id}"));
        Ok(())
    }
    async fn set_marked_unread(&self, id: String, unread: bool) -> Result<()> {
        self.record(format!("set_marked_unread {id} {unread}"));
        Ok(())
    }
    async fn set_pinned(&self, id: String, pinned: bool) -> Result<()> {
        self.record(format!("set_pinned {id} {pinned}"));
        Ok(())
    }
    async fn set_pin_order(&self, id: String, order: f64) -> Result<()> {
        self.record(format!("set_pin_order {id} {order}"));
        Ok(())
    }
    async fn set_archived(&self, id: String, archived: bool) -> Result<()> {
        self.record(format!("set_archived {id} {archived}"));
        Ok(())
    }
    async fn set_notification_mode(&self, id: String, _: NotificationMode) -> Result<()> {
        self.record(format!("set_notification_mode {id}"));
        Ok(())
    }
    async fn leave(&self, id: String) -> Result<()> {
        self.record(format!("leave {id}"));
        Ok(())
    }
    async fn accept_invite(&self, id: String) -> Result<()> {
        self.record(format!("accept_invite {id}"));
        Ok(())
    }
    async fn decline_invite(&self, id: String) -> Result<()> {
        self.record(format!("decline_invite {id}"));
        Ok(())
    }
    async fn join(&self, address: String) -> Result<String> {
        Ok(format!("!joined-{address}"))
    }
    async fn start_direct_chat(&self, user_id: String) -> Result<String> {
        Ok(format!("!dm-{user_id}"))
    }
    async fn create_group(&self, name: String, _: Vec<String>) -> Result<String> {
        Ok(format!("!group-{name}"))
    }
    async fn invite(&self, id: String, _: Vec<String>) -> Result<()> {
        self.record(format!("invite {id}"));
        Ok(())
    }
    async fn set_name(&self, id: String, _: String) -> Result<()> {
        self.record(format!("set_name {id}"));
        Ok(())
    }
    async fn set_topic(&self, id: String, _: String) -> Result<()> {
        self.record(format!("set_topic {id}"));
        Ok(())
    }
    async fn members(&self, _: String) -> Result<Vec<Member>> {
        Ok(Vec::new())
    }
    async fn load_draft(&self, id: String, _: Option<String>) -> Option<String> {
        Some(format!("draft in {id}"))
    }
    async fn save_draft(&self, id: String, _: Option<String>, _: String) {
        self.record(format!("save_draft {id}"));
    }
    async fn send_message(&self, id: String, _: ComposedMessage) -> Result<()> {
        self.record(format!("send_message {id}"));
        Ok(())
    }
    async fn timeline(
        &self,
        id: String,
        _: TimelineFocus,
        _: Arc<dyn TimelineListener>,
    ) -> Result<Arc<dyn TimelineEngine>> {
        self.record(format!("timeline {id}"));
        Ok(Arc::new(FakeTimeline::default()))
    }
    async fn search(&self, query: String, _: SearchArea, _: SearchFilters) -> Result<Arc<dyn SearchEngine>> {
        Ok(Arc::new(FakeSearch { account: self.id.clone(), query, given: Mutex::new(false) }))
    }
    async fn search_people(&self, _: String) -> Result<Vec<Person>> {
        Ok(Vec::new())
    }
    async fn profile(&self, user_id: String) -> Result<Person> {
        Ok(Person { user_id, display_name: None, avatar_url: None })
    }
    async fn set_display_name(&self, _: String) -> Result<()> {
        Ok(())
    }
    async fn set_avatar(&self, _: Vec<u8>, _: String) -> Result<()> {
        Ok(())
    }
    async fn remove_avatar(&self) -> Result<()> {
        Ok(())
    }
    async fn blocked_people(&self) -> Result<Vec<Person>> {
        Ok(Vec::new())
    }
    async fn blocked_user_ids(&self) -> Vec<String> {
        Vec::new()
    }
    async fn block(&self, _: String) -> Result<()> {
        Ok(())
    }
    async fn unblock(&self, _: String) -> Result<()> {
        Ok(())
    }
    async fn load_avatar(&self, url: String, _: u32) -> Result<Vec<u8>> {
        self.record(format!("load_avatar {url}"));
        Ok(self.id.as_str().as_bytes().to_vec())
    }
    async fn load_thumbnail(&self, _: String, _: u32, _: u32, _: bool) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }
    async fn load_media(&self, _: String) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }
    async fn save_media(&self, _: String, filename: String) -> Result<String> {
        Ok(filename)
    }
    async fn link_preview(&self, _: String) -> Result<Option<LinkPreview>> {
        Ok(None)
    }
    async fn register_push(&self, target: PushTarget) -> Result<()> {
        self.pushes.lock().unwrap().push(target);
        if self.push_fails.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(XeniaError::ServerUnreachable);
        }
        Ok(())
    }
    async fn unregister_push(&self, _: String, _: String) -> Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeTimeline {
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl TimelineEngine for FakeTimeline {
    async fn load_older(&self) {}
    async fn load_newer(&self) {}
    async fn send(&self, _: ComposedMessage, _: Option<String>) -> Result<()> {
        Ok(())
    }
    async fn edit(&self, _: String, _: ComposedMessage) -> Result<()> {
        Ok(())
    }
    async fn delete(&self, _: String) -> Result<()> {
        Ok(())
    }
    async fn toggle_reaction(&self, _: String, _: String) -> Result<()> {
        Ok(())
    }
    async fn retry(&self, _: String) -> Result<()> {
        Ok(())
    }
    async fn set_pinned(&self, _: String, _: bool) -> Result<()> {
        Ok(())
    }
    async fn set_typing(&self, _: bool) {}
    async fn mark_read(&self) {}
    async fn send_attachment(&self, _: Attachment, _: Option<String>) -> Result<()> {
        Ok(())
    }
    async fn forward(&self, row_id: String, to_id: String) -> Result<()> {
        self.calls.lock().unwrap().push(format!("forward {row_id} {to_id}"));
        Ok(())
    }
    fn editable_text(&self, _: String) -> Option<EditableText> {
        None
    }
    fn expand_notes(&self, _: String) {}
}

struct FakeSearch {
    account: AccountId,
    query: String,
    given: Mutex<bool>,
}

#[async_trait]
impl SearchEngine for FakeSearch {
    async fn next_batch(&self) -> Result<Option<Vec<MessageHit>>> {
        if std::mem::replace(&mut *self.given.lock().unwrap(), true) {
            return Ok(None);
        }
        Ok(Some(vec![MessageHit {
            account_id: self.account.clone(),
            room_id: "!r".into(),
            event_id: format!("${}", &self.account.as_str()[34..]),
            sender_id: "@maya:x".into(),
            sender_name: "Maya".into(),
            sender_avatar_url: None,
            is_own: false,
            body: Body::Text { text: self.query.clone() },
            text: self.query.clone(),
            // The second account's hit is newer.
            timestamp_ms: i64::from(self.account.as_str().as_bytes()[35]),
            score: 0,
            snippet: Vec::new(),
        }]))
    }
    fn cancel(&self) {}
    async fn coverage(&self) -> SearchCoverage {
        SearchCoverage::default()
    }
}

// MARK: What the app hears

#[derive(Default)]
struct Heard {
    accounts: Mutex<Vec<Vec<AccountInfo>>>,
    lists: Mutex<Vec<ListState>>,
    mirror: Mutex<crate::lists::ListMirror>,
}

impl MessengerListener for Heard {
    fn on_accounts_changed(&self, accounts: Vec<AccountInfo>) {
        self.accounts.lock().unwrap().push(accounts);
    }
    fn on_lists_changed(&self, change: crate::lists::ListChange) {
        let state = self.mirror.lock().unwrap().apply(change);
        self.lists.lock().unwrap().push(state);
    }
    fn on_incoming_message(&self, _: IncomingMessage) {}
    fn on_encryption_changed(&self, _: AccountId, _: EncryptionStatus) {}
    fn on_verification_request(&self, _: AccountId, _: VerificationPeer) {}
}

impl Heard {
    fn last_list(&self) -> Option<ListState> {
        self.lists.lock().unwrap().last().cloned()
    }
}

/// Waits (up to a few seconds) for the app to have heard something.
async fn until(mut done: impl FnMut() -> bool) {
    for _ in 0..300 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never happened");
}

// MARK: A device

struct Device {
    dir: tempfile::TempDir,
    secrets: Arc<Secrets>,
    heard: Arc<Heard>,
    fakes: Arc<Mutex<HashMap<AccountId, Arc<Fake>>>>,
}

fn id(n: u8) -> AccountId {
    AccountId::parse(&format!("00000000-0000-4000-8000-0000000000{n:02}")).expect("a UUID")
}

fn conversation(account: u8, room: &str) -> ConversationRef {
    ConversationRef::new(&id(account), room)
}

impl Device {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            secrets: Arc::new(Secrets::default()),
            heard: Arc::default(),
            fakes: Arc::default(),
        }
    }

    /// A device with these accounts saved and signed in.
    fn with_accounts(ns: &[u8]) -> Self {
        let device = Self::new();
        let mut registry = Registry::default();
        for n in ns {
            registry.push(AccountRecord::new(id(*n), Network::Matrix));
            device.secrets.save(session_key(&id(*n)), "{}".into());
        }
        registry.save(device.secrets.as_ref(), &device.data());
        device
    }

    fn data(&self) -> String {
        self.dir.path().join("data").to_string_lossy().into_owned()
    }

    fn messenger(&self) -> Arc<Messenger> {
        let config = ClientConfig {
            data_dir: self.data(),
            cache_dir: self.dir.path().join("cache").to_string_lossy().into_owned(),
            device_name: String::new(),
            user_agent: String::new(),
            default_server: "example.org".into(),
            srv_resolver: None,
            index_dir: None,
        };
        let fakes = Arc::clone(&self.fakes);
        let factory: EngineFactory = Arc::new(move |record, cx| {
            if record.network != Network::Matrix {
                return None;
            }
            let fake = Arc::new(Fake {
                id: record.id.clone(),
                secrets: cx.secrets,
                events: cx.events,
                calls: Mutex::default(),
                conversations: Mutex::default(),
                pushes: Mutex::default(),
                push_fails: Default::default(),
            });
            fakes.lock().unwrap().insert(record.id.clone(), Arc::clone(&fake));
            Some(fake as Arc<dyn NetworkAccount>)
        });
        Messenger::with_factory(
            config,
            Arc::clone(&self.secrets) as Arc<dyn SecretStore>,
            Arc::clone(&self.heard) as Arc<dyn MessengerListener>,
            factory,
        )
    }

    fn fake(&self, n: u8) -> Arc<Fake> {
        Arc::clone(self.fakes.lock().unwrap().get(&id(n)).expect("the account's engine"))
    }

    fn saved_ids(&self) -> Vec<AccountId> {
        Registry::read(self.secrets.as_ref()).accounts().iter().map(|a| a.id.clone()).collect()
    }
}

fn matrix(password: &str) -> AccountCredentials {
    AccountCredentials::Matrix { server: "example.org".into(), username: "luke".into(), password: password.into() }
}

fn appearance(name: &str) -> AccountAppearance {
    AccountAppearance { name: name.into(), color: 3, symbol: String::new() }
}

// MARK: Starting

#[tokio::test]
async fn the_account_from_before_accounts_comes_up_signed_in() {
    let device = Device::new();
    let legacy = serde_json::json!({
        "session": { "user_id": "@luke:example.org", "device_id": "D", "access_token": "t" },
        "homeserver_url": "https://example.org",
        "folder": "6f9619ff-8b86-d011-b42d-00c04fc964ff",
        "passphrase": "p",
    });
    device.secrets.save(LEGACY_SESSION_KEY.into(), legacy.to_string());
    let messenger = device.messenger();
    messenger.clone().start().await;
    let accounts = messenger.accounts();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id.as_str(), "6f9619ff-8b86-d011-b42d-00c04fc964ff");
    assert_eq!(accounts[0].state, AccountState::SignedIn);
    assert!(device.secrets.get(LEGACY_SESSION_KEY).is_none());
    assert!(device.secrets.get(&session_key(&accounts[0].id)).is_some());
}

#[tokio::test]
async fn every_saved_account_restores_once() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    messenger.clone().start().await;
    assert_eq!(device.fake(1).calls(), ["restore"]);
    assert_eq!(device.fake(2).calls(), ["restore"]);
    let states: Vec<_> = messenger.accounts().iter().map(|a| a.state).collect();
    assert_eq!(states, [AccountState::SignedIn, AccountState::SignedIn]);
}

#[tokio::test]
async fn an_account_whose_sign_in_never_finished_is_dropped_and_one_that_did_is_kept() {
    let device = Device::new();
    let mut registry = Registry::default();
    let mut abandoned = AccountRecord::new(id(1), Network::Matrix);
    abandoned.pending = true;
    let mut finished = AccountRecord::new(id(2), Network::Matrix);
    finished.pending = true;
    registry.push(abandoned);
    registry.push(finished);
    registry.save(device.secrets.as_ref(), &device.data());
    device.secrets.save(session_key(&id(2)), "{}".into());

    let messenger = device.messenger();
    messenger.clone().start().await;
    assert_eq!(messenger.accounts().iter().map(|a| a.id.clone()).collect::<Vec<_>>(), [id(2)]);
    until(|| device.saved_ids() == [id(2)]).await;
    assert!(!Registry::read(device.secrets.as_ref()).accounts()[0].pending);
}

#[tokio::test]
async fn accounts_this_build_cant_open_are_kept_untouched() {
    let device = Device::with_accounts(&[1]);
    let mut registry = Registry::read(device.secrets.as_ref());
    registry.push(AccountRecord::new(id(2), Network::Xmpp));
    let future = serde_json::json!({ "id": id(3).as_str(), "network": "carrier-pigeon" });
    registry.keep_other(future.clone());
    registry.save(device.secrets.as_ref(), &device.data());

    let messenger = device.messenger();
    messenger.clone().start().await;
    assert_eq!(messenger.accounts().iter().map(|a| a.id.clone()).collect::<Vec<_>>(), [id(1)]);
    // Changing the order saves the registry; the others are still in it.
    messenger.clone().reorder_accounts(vec![id(1)]).await;
    let saved = Registry::read(device.secrets.as_ref());
    assert_eq!(saved.accounts().iter().map(|a| a.id.clone()).collect::<Vec<_>>(), [id(1), id(2)]);
    assert_eq!(saved.others(), [future]);
}

// MARK: Routing

#[tokio::test]
async fn actions_go_to_the_conversations_account_only() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    messenger.mark_read(conversation(2, "!same:x")).await.unwrap();
    messenger.set_archived(conversation(1, "!same:x"), true).await.unwrap();
    messenger
        .send_message(conversation(2, "!same:x"), crate::text::compose_message("hi".into(), vec![]))
        .await
        .unwrap();
    assert_eq!(device.fake(1).calls(), ["restore", "set_archived !same:x true"]);
    assert_eq!(device.fake(2).calls(), ["restore", "mark_read !same:x", "send_message !same:x"]);
    assert_eq!(messenger.load_draft(conversation(2, "!d"), None).await.as_deref(), Some("draft in !d"));
    assert_eq!(messenger.load_avatar(id(1), "mxc://a".into(), 64).await.unwrap(), id(1).as_str().as_bytes());
}

#[tokio::test]
async fn an_unknown_account_is_refused() {
    let device = Device::with_accounts(&[1]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    assert_eq!(messenger.mark_read(conversation(9, "!x")).await, Err(XeniaError::UnknownAccount));
    assert!(messenger.matrix(id(9)).is_none());
    assert!(device.fake(1).calls().iter().all(|c| !c.starts_with("mark_read")));
}

#[tokio::test]
async fn new_conversations_come_back_in_their_account() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    let chat = messenger.start_direct_chat(id(2), "@maya:x".into()).await.unwrap();
    assert_eq!(chat, conversation(2, "!dm-@maya:x"));
    let group = messenger.create_group(id(1), "Crit".into(), vec![]).await.unwrap();
    assert_eq!(group, conversation(1, "!group-Crit"));
}

#[tokio::test]
async fn timelines_carry_their_conversation_and_forward_only_within_the_account() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    struct Rows;
    impl TimelineListener for Rows {
        fn on_update(&self, _: crate::timeline::TimelineUpdate) {}
        fn on_typing(&self, _: Vec<crate::timeline::Reader>) {}
    }
    let timeline = messenger.timeline(conversation(2, "!t"), TimelineFocus::Live, Arc::new(Rows)).await.unwrap();
    assert_eq!(timeline.conversation(), conversation(2, "!t"));
    assert!(device.fake(2).calls().contains(&"timeline !t".to_owned()));
    assert_eq!(timeline.forward("row".into(), conversation(1, "!o")).await, Err(XeniaError::Unsupported));
    assert_eq!(timeline.forward("row".into(), conversation(2, "!o")).await, Ok(()));
    assert_eq!(timeline.report("row".into(), None).await, Err(XeniaError::Unsupported), "the stand-in doesn't report");
}

#[tokio::test]
async fn a_search_across_accounts_merges_their_results_newest_first() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    let everywhere = SearchScope::Accounts { accounts: vec![], kind: None };
    let search = messenger.search_messages("lunch".into(), everywhere, SearchFilters::default()).await.unwrap();
    let hits = search.clone().next_batch().await.unwrap().unwrap();
    assert_eq!(hits.iter().map(|h| h.account_id.clone()).collect::<Vec<_>>(), [id(2), id(1)]);
    assert_eq!(search.next_batch().await.unwrap(), None);

    let one = SearchScope::Accounts { accounts: vec![id(1)], kind: Some(Scope::Chats) };
    let search = messenger.search_messages("lunch".into(), one, SearchFilters::default()).await.unwrap();
    let hits = search.next_batch().await.unwrap().unwrap();
    assert_eq!(hits.iter().map(|h| h.account_id.clone()).collect::<Vec<_>>(), [id(1)]);
}

// MARK: Lists

#[tokio::test]
async fn the_lists_merge_every_account_and_follow_the_query() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    let mut maya = room("!maya", "Maya", true);
    maya.timestamp_ms = 20;
    let mut design = room("!design", "Design", false);
    design.timestamp_ms = 10;
    design.is_unread = true;
    device.fake(1).show(vec![maya]);
    device.fake(2).show(vec![design]);
    until(|| device.heard.last_list().is_some_and(|l| l.is_loaded && l.together.rows.len() == 2)).await;
    let state = device.heard.last_list().unwrap();
    let rows: Vec<_> = state.together.rows.iter().map(|r| (r.account_id.clone(), r.id.clone())).collect();
    assert_eq!(rows, [(id(1), "!maya".to_owned()), (id(2), "!design".to_owned())]);
    assert_eq!(state.accounts.iter().map(|a| a.account_id.clone()).collect::<Vec<_>>(), [id(1), id(2)]);
    assert_eq!(state.together.unread.total, 1);

    let before = state.revision;
    messenger.set_list_query(ListQuery { filter: ListFilter::Unread, ..Default::default() }).await;
    // Sent by the time the call returns.
    let filtered = device.heard.last_list().unwrap();
    assert!(filtered.revision > before);
    assert_eq!(filtered.together.rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["!design"]);
    assert_eq!(messenger.list_state().revision, filtered.revision);

    // Asking for the same lists again sends nothing.
    let count = device.heard.lists.lock().unwrap().len();
    messenger.set_list_query(ListQuery { filter: ListFilter::Unread, ..Default::default() }).await;
    assert_eq!(device.heard.lists.lock().unwrap().len(), count);
}

#[tokio::test]
async fn a_signed_out_account_stays_listed_and_its_conversations_leave() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    device.fake(1).show(vec![room("!a", "A", true)]);
    device.fake(2).show(vec![room("!b", "B", true)]);
    until(|| device.heard.last_list().is_some_and(|l| l.together.rows.len() == 2)).await;
    device.fake(2).events.on_session_changed(SessionState::SignedOut { reason: Some(SignOutReason::SessionRevoked) });
    until(|| device.heard.last_list().is_some_and(|l| l.together.rows.len() == 1)).await;
    let accounts = messenger.accounts();
    assert_eq!(accounts[1].state, AccountState::SignedOut { reason: Some(SignOutReason::SessionRevoked) });
    assert_eq!(device.saved_ids(), [id(1), id(2)], "it can be signed in again");
}

// MARK: Adding and removing

#[tokio::test]
async fn an_added_account_is_saved_after_the_others_once_signed_in() {
    let device = Device::with_accounts(&[1]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    let added = messenger.clone().add_account(matrix("right"), appearance(" Work ")).await.unwrap();
    assert_eq!(added.name, "Work");
    assert_eq!(added.title, "Work");
    assert_eq!(added.state, AccountState::SignedIn);
    assert_eq!(device.saved_ids(), [id(1), added.id.clone()]);
    assert!(!Registry::read(device.secrets.as_ref()).get(&added.id).unwrap().pending);
    let heard = device.heard.accounts.lock().unwrap().last().cloned().unwrap();
    assert_eq!(heard.len(), 2);
}

#[tokio::test]
async fn a_failed_sign_in_leaves_nothing_behind() {
    let device = Device::with_accounts(&[1]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    let failed = messenger.clone().add_account(matrix("wrong"), appearance("")).await;
    assert_eq!(failed, Err(XeniaError::InvalidCredentials));
    assert_eq!(messenger.accounts().len(), 1);
    assert_eq!(device.saved_ids(), [id(1)]);
}

#[tokio::test]
async fn a_network_this_build_cant_run_is_refused_and_not_saved() {
    let device = Device::with_accounts(&[1]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    let xmpp = AccountCredentials::Xmpp { address: "luke@example.org".into(), password: "pw".into() };
    assert_eq!(messenger.clone().add_account(xmpp, appearance("")).await, Err(XeniaError::Unsupported));
    assert_eq!(device.saved_ids(), [id(1)]);
}

#[tokio::test]
async fn an_account_can_be_added_before_start() {
    let device = Device::with_accounts(&[1]);
    let messenger = device.messenger();
    let added = messenger.clone().add_account(matrix("right"), appearance("")).await.unwrap();
    assert_eq!(device.saved_ids(), [id(1), added.id]);
    messenger.clone().start().await;
    assert_eq!(device.fake(1).calls(), ["restore"]);
}

#[tokio::test]
async fn signing_in_again_keeps_the_accounts_place_and_name() {
    let device = Device::with_accounts(&[1, 2]);
    device.secrets.delete(session_key(&id(1)));
    let messenger = device.messenger();
    messenger.clone().start().await;
    assert_eq!(messenger.accounts()[0].state, AccountState::SignedOut { reason: None });
    messenger.clone().update_account(id(1), appearance("Home")).await.unwrap();
    let again = messenger.clone().sign_in_again(id(1), matrix("right")).await.unwrap();
    assert_eq!((again.id, again.name, again.state), (id(1), "Home".to_owned(), AccountState::SignedIn));
    assert_eq!(device.saved_ids(), [id(1), id(2)]);
    let xmpp = AccountCredentials::Xmpp { address: "a@b".into(), password: "p".into() };
    assert_eq!(messenger.clone().sign_in_again(id(2), xmpp).await, Err(XeniaError::Unsupported));
}

#[tokio::test]
async fn removing_an_account_touches_no_other() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    device.fake(1).show(vec![room("!a", "A", true)]);
    device.fake(2).show(vec![room("!b", "B", true)]);
    messenger.clone().remove_account(id(1)).await.unwrap();
    assert_eq!(device.fake(1).calls().last().map(String::as_str), Some("sign_out"));
    assert!(!device.fake(2).calls().contains(&"sign_out".to_owned()));
    assert_eq!(device.saved_ids(), [id(2)]);
    assert!(device.secrets.get(&session_key(&id(2))).is_some());
    until(|| device.heard.last_list().is_some_and(|l| l.accounts.len() == 1 && l.together.rows.len() == 1)).await;
    assert_eq!(messenger.clone().remove_account(id(1)).await, Err(XeniaError::UnknownAccount));
}

#[tokio::test]
async fn accounts_reorder_for_tabs_and_lists() {
    let device = Device::with_accounts(&[1, 2, 3]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    messenger.clone().reorder_accounts(vec![id(3), id(1)]).await;
    assert_eq!(messenger.accounts().iter().map(|a| a.id.clone()).collect::<Vec<_>>(), [id(3), id(1), id(2)]);
    assert_eq!(device.saved_ids(), [id(3), id(1), id(2)]);
    until(|| device.heard.last_list().is_some_and(|l| l.accounts.first().map(|a| a.account_id.clone()) == Some(id(3))))
        .await;
}

// MARK: Organize

#[tokio::test]
async fn categories_group_accounts_and_go_with_them() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    assert_eq!(messenger.suggested_categories().len(), 2);
    let work = messenger.clone().add_category(" Work ".into(), 4, "briefcase".into()).await.unwrap();
    assert_eq!(work.name, "Work");
    assert!(messenger.suggested_categories().is_empty());
    messenger.clone().set_account_category(id(2), Some(work.id.clone())).await.unwrap();
    assert_eq!(messenger.clone().set_account_category(id(1), Some("nope".into())).await, Err(XeniaError::NotFound));
    device.fake(1).show(vec![room("!home", "Home", true)]);
    device.fake(2).show(vec![room("!standup", "Standup", false)]);
    until(|| device.heard.last_list().is_some_and(|l| l.categories.first().is_some_and(|c| c.list.rows.len() == 1)))
        .await;
    let state = device.heard.last_list().unwrap();
    assert_eq!(state.categories[0].list.rows[0].id, "!standup");
    assert_eq!(messenger.accounts()[1].category_id, Some(work.id.clone()));

    // Settings survive a restart.
    let reread = crate::organize::load(&device.data());
    assert_eq!(reread.categories, std::slice::from_ref(&work));

    messenger.clone().remove_category(work.id.clone()).await.unwrap();
    assert_eq!(messenger.accounts()[1].category_id, None);
    until(|| Registry::read(device.secrets.as_ref()).accounts()[1].category_id.is_none()).await;
    until(|| device.heard.last_list().is_some_and(|l| l.categories.is_empty())).await;
}

#[tokio::test]
async fn the_organize_mode_is_kept() {
    let device = Device::with_accounts(&[1]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    let settings = messenger.clone().set_organize_mode(crate::organize::OrganizeMode::ByAccount).await.unwrap();
    assert_eq!(settings.mode, crate::organize::OrganizeMode::ByAccount);
    let again = Device { dir: device.dir, secrets: device.secrets, heard: Arc::default(), fakes: Arc::default() };
    let messenger = again.messenger();
    messenger.clone().start().await;
    assert_eq!(messenger.organize_settings().mode, crate::organize::OrganizeMode::ByAccount);
}

// MARK: Push and pins

#[tokio::test]
async fn each_account_registers_its_pusher_with_its_id_and_only_a_lone_one_sets_the_badge() {
    let registration = crate::push::PushRegistration {
        push_key: "ab".into(),
        app_id: "dev.xenia.matrix.ios".into(),
        gateway_url: "https://gateway/_matrix/push/v1/notify".into(),
        app_name: "Xenia".into(),
        device_name: "iPhone".into(),
        lang: "en".into(),
    };
    let device = Device::with_accounts(&[1]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    messenger.clone().register_push(registration.clone()).await.unwrap();
    let first = device.fake(1).pushes.lock().unwrap().clone();
    assert_eq!(first.len(), 1);
    assert!(first[0].sets_badge);
    assert_eq!(first[0].account_id, id(1));

    // A second account: both register again, and neither sets the badge.
    let added = messenger.clone().add_account(matrix("right"), appearance("")).await.unwrap();
    let added_fake = Arc::clone(device.fakes.lock().unwrap().get(&added.id).unwrap());
    until(|| added_fake.pushes.lock().unwrap().iter().any(|p| !p.sets_badge)).await;
    until(|| device.fake(1).pushes.lock().unwrap().last().is_some_and(|p| !p.sets_badge)).await;
    assert_eq!(added_fake.pushes.lock().unwrap().last().unwrap().account_id, added.id);
}

/// One account that can't register doesn't make the device unregistered; only all of them
/// failing does.
#[tokio::test]
async fn registering_for_push_fails_only_when_every_account_fails() {
    use std::sync::atomic::Ordering;
    let registration = crate::push::PushRegistration {
        push_key: "ab".into(),
        app_id: "dev.xenia.matrix.ios".into(),
        gateway_url: "https://gateway/_matrix/push/v1/notify".into(),
        app_name: "Xenia".into(),
        device_name: "iPhone".into(),
        lang: "en".into(),
    };
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    device.fake(1).push_fails.store(true, Ordering::Relaxed);
    messenger.clone().register_push(registration.clone()).await.expect("the other account registered");
    assert_eq!(device.fake(2).pushes.lock().unwrap().len(), 1, "every account was asked");

    device.fake(2).push_fails.store(true, Ordering::Relaxed);
    assert_eq!(messenger.clone().register_push(registration.clone()).await, Err(XeniaError::ServerUnreachable));

    // No accounts: nothing failed.
    let empty = Device::new().messenger();
    empty.clone().start().await;
    assert!(empty.register_push(registration).await.is_ok());
}

#[tokio::test]
async fn arranging_pins_saves_places_in_each_pins_account() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    let pinned = |id: &str, order: f64| {
        let mut r = room(id, id, true);
        r.is_pinned = true;
        r.pin_order = Some(order);
        r
    };
    device.fake(1).show(vec![pinned("!a", 0.2)]);
    device.fake(2).show(vec![pinned("!b", 0.4)]);
    messenger.arrange_pins(vec![conversation(2, "!b"), conversation(1, "!a")]).await.unwrap();
    assert_eq!(device.fake(2).calls().last().map(String::as_str), Some("set_pin_order !b 0.1"));
    assert!(device.fake(1).calls().iter().all(|c| !c.starts_with("set_pin_order")));
}

#[tokio::test]
async fn pausing_holds_for_every_account() {
    let device = Device::with_accounts(&[1, 2]);
    let messenger = device.messenger();
    messenger.pause().await;
    messenger.clone().start().await;
    assert_eq!(device.fake(1).calls(), ["pause", "restore"], "opened paused, before restoring");
    messenger.resume().await;
    assert_eq!(device.fake(2).calls(), ["pause", "restore", "resume"]);
    assert!(device.secrets.get(REGISTRY_KEY).is_some());
}

#[tokio::test]
async fn an_xmpp_accounts_password_is_offered_by_account_not_by_key() {
    let device = Device::with_accounts(&[1]);
    let jid = xenia_xmpp::BareJid::new("sam@example.org").expect("jid");
    let stored = crate::networks::xmpp::session::StoredXmpp::new(&jid);
    crate::networks::xmpp::session::save(device.secrets.as_ref(), &id(2), &stored).expect("saved");
    device.secrets.save(xenia_xmpp::AccountConfig::password_key_for(&jid), "hunter2".into());
    let messenger = device.messenger();
    assert_eq!(messenger.xmpp_password(id(2)).await.as_deref(), Some("hunter2"));
    assert_eq!(messenger.xmpp_password(id(1)).await, None, "a Matrix account has none");
}

#[tokio::test]
async fn new_message_opens_a_chat_for_one_person_and_a_group_for_several() {
    let device = Device::with_accounts(&[1]);
    let messenger = device.messenger();
    messenger.clone().start().await;
    let hello = || Some(crate::text::compose_message("hi".into(), Vec::new()));

    let chat = messenger.start_conversation(id(1), vec!["@sam:x".into()], None, hello()).await.expect("a chat");
    assert_eq!(chat.conversation.id, "!dm-@sam:x");
    assert!(chat.sent);

    let group = messenger
        .start_conversation(id(1), vec!["@sam:x".into(), "@maya:x".into()], Some("Trip".into()), hello())
        .await
        .expect("a group");
    assert_eq!(group.conversation.id, "!group-Trip");
    let sends: Vec<String> = device.fake(1).calls().into_iter().filter(|c| c.starts_with("send_message")).collect();
    assert_eq!(sends, vec!["send_message !dm-@sam:x", "send_message !group-Trip"]);

    let nobody = messenger.start_conversation(id(1), Vec::new(), None, hello()).await;
    assert_eq!(nobody, Err(XeniaError::NotFound));
}
