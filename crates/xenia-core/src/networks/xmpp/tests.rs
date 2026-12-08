//! The XMPP adapter against a real Quark server, through the Messenger as the app uses it: two
//! XMPP accounts on one device and no Matrix, their lists together, by account and by category,
//! OMEMO chats, timeline rows following corrections, reactions and retractions, signing up
//! openly and with invitations, contact codes, the push app server, and the notification
//! extension fetching messages while the app holds the account's session or doesn't.
//!
//! Quark's binary comes from `QUARK_BIN` (default `/home/user/quark/target/release/quark`);
//! without it these tests pass without running.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use xenia_xmpp::testkit::{DOMAIN, Options, PASSWORD, PushGateway, TestServer, WAIT};

use super::session::Reach;
use crate::{
    accounts::{AccountAppearance, AccountInfo, AccountLabel, AccountState, tests::Secrets},
    content::Body,
    encryption::EncryptionStatus,
    error::XeniaError,
    ids::{AccountId, ConversationRef, Network},
    lists::ListState,
    messenger::{AccountCredentials, Messenger, MessengerListener},
    models::{ConversationSummary, EncryptionProtocol, EncryptionState, RoomPreview, SendState},
    network::IdentityTrust,
    notifications::IncomingMessage,
    platform::{ClientConfig, SecretStore},
    push::PushRegistration,
    text::compose_message,
    timeline::{
        MessageContent, Reader, SenderTrust, TimelineFocus, TimelineListener, TimelineMessage, TimelineRow,
        TimelineUpdate,
    },
    verification::VerificationPeer,
};

const TOKEN: &str = "5f0c2a4b6d8e1f3a5c7e9b1d3f5a7c9e5f0c2a4b6d8e1f3a5c7e9b1d3f5a7c9e";

macro_rules! quark_or_skip {
    ($options:expr) => {
        match TestServer::start_with($options).await {
            Some(server) => server,
            None => return,
        }
    };
}

#[derive(Default)]
struct Heard {
    incoming: Mutex<Vec<IncomingMessage>>,
    accounts: Mutex<Vec<AccountInfo>>,
}

impl MessengerListener for Heard {
    fn on_accounts_changed(&self, accounts: Vec<AccountInfo>) {
        *self.accounts.lock().expect("lock") = accounts;
    }
    fn on_lists_changed(&self, _: crate::lists::ListChange) {}
    fn on_incoming_message(&self, message: IncomingMessage) {
        self.incoming.lock().expect("lock").push(message);
    }
    fn on_encryption_changed(&self, _: AccountId, _: EncryptionStatus) {}
    fn on_verification_request(&self, _: AccountId, _: VerificationPeer) {}
}

/// One device running the app.
struct App {
    _dir: tempfile::TempDir,
    config: ClientConfig,
    secrets: Arc<Secrets>,
    reach: Reach,
    heard: Arc<Heard>,
    messenger: Arc<Messenger>,
}

fn reach(server: &TestServer) -> Reach {
    Reach {
        trust: Some(server.trust()),
        server: Some(server.address()),
        http_resolve: server.http_resolve(),
        timeouts: Some(TestServer::timeouts()),
        srv_resolver: None,
    }
}

fn appearance(name: &str) -> AccountAppearance {
    AccountAppearance { name: name.into(), color: 0, symbol: String::new() }
}

fn address(user: &str) -> String {
    format!("{user}@{DOMAIN}")
}

impl App {
    async fn start(server: &TestServer) -> Self {
        let dir = tempfile::tempdir().expect("dir");
        let config = ClientConfig {
            data_dir: dir.path().join("data").to_string_lossy().into_owned(),
            cache_dir: dir.path().join("cache").to_string_lossy().into_owned(),
            device_name: "Xenia on iPhone".into(),
            user_agent: "Xenia/test".into(),
            default_server: "matrix.org".into(),
            srv_resolver: None,
            index_dir: None,
        };
        let secrets = Secrets::with(&[]);
        let heard = Arc::new(Heard::default());
        let reach = reach(server);
        let messenger = Messenger::reaching(
            config.clone(),
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
            Arc::clone(&heard) as Arc<dyn MessengerListener>,
            reach.clone(),
        );
        messenger.clone().start().await;
        Self { _dir: dir, config, secrets, reach, heard, messenger }
    }

    async fn sign_in(&self, user: &str) -> AccountInfo {
        let credentials = AccountCredentials::Xmpp { address: address(user), password: PASSWORD.into() };
        self.messenger.clone().add_account(credentials, appearance(user)).await.expect("signs in")
    }

    /// Waits for the lists to satisfy `check`.
    async fn list_until(&self, what: &str, check: impl Fn(&ListState) -> bool) -> ListState {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let state = self.messenger.list_state();
            if check(&state) {
                return state;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}: {state:#?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Waits for a conversation of an account to satisfy `check`.
    async fn conversation_until(
        &self,
        account: &AccountId,
        id: &str,
        what: &str,
        check: impl Fn(&ConversationSummary) -> bool,
    ) -> ConversationSummary {
        let state = self.list_until(what, |s| row(s, account, id).is_some_and(|r| check(&r))).await;
        row(&state, account, id).expect("the row")
    }

    fn label(&self, account: &AccountId) -> AccountLabel {
        self.messenger.accounts().into_iter().find(|a| a.id == *account).expect("account").label()
    }

    /// The same device after a relaunch: a new Messenger on the same folders and secrets.
    async fn relaunch(self) -> Self {
        self.messenger.pause().await;
        let messenger = Messenger::reaching(
            self.config.clone(),
            Arc::clone(&self.secrets) as Arc<dyn SecretStore>,
            Arc::clone(&self.heard) as Arc<dyn MessengerListener>,
            self.reach.clone(),
        );
        messenger.clone().start().await;
        Self { messenger, ..self }
    }

    /// An extension's view of one of this device's accounts.
    async fn extension(&self, account: &AccountId) -> super::extension::XmppExtension {
        let secrets: Arc<dyn SecretStore> = Arc::clone(&self.secrets) as Arc<dyn SecretStore>;
        super::extension::open(&self.config, &secrets, self.label(account), &self.reach)
            .await
            .expect("opens")
            .expect("signed in")
    }

    fn outbox_entries(&self) -> usize {
        std::fs::read_dir(std::path::Path::new(&self.config.data_dir).join("outbox"))
            .map(|entries| entries.flatten().filter(|e| !e.file_name().to_string_lossy().starts_with('.')).count())
            .unwrap_or(0)
    }
}

/// Waits for `check`, polling.
async fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn says(row: &ConversationSummary, text: &str) -> bool {
    matches!(&row.preview, RoomPreview::Message { body: Body::Text { text: t }, .. } if t == text)
}

fn row(state: &ListState, account: &AccountId, id: &str) -> Option<ConversationSummary> {
    let list = &state.accounts.iter().find(|a| a.account_id == *account)?.list;
    list.pins.iter().chain(&list.rows).chain(&list.archived).find(|r| r.id == id).cloned()
}

fn chat(account: &AccountInfo, user: &str) -> ConversationRef {
    ConversationRef::new(&account.id, address(user))
}

/// Rows as an open conversation sees them.
#[derive(Default)]
struct Rows {
    last: Mutex<Option<TimelineUpdate>>,
}

impl TimelineListener for Rows {
    fn on_update(&self, update: TimelineUpdate) {
        *self.last.lock().expect("lock") = Some(update);
    }
    fn on_typing(&self, _: Vec<Reader>) {}
}

impl Rows {
    async fn until(&self, what: &str, check: impl Fn(&TimelineUpdate) -> bool) -> TimelineUpdate {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            if let Some(update) = self.last.lock().expect("lock").clone()
                && check(&update)
            {
                return update;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}: {:#?}", self.last.lock());
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    async fn message_until(&self, what: &str, check: impl Fn(&TimelineMessage) -> bool) -> TimelineMessage {
        let update = self.until(what, |u| messages(u).any(&check)).await;
        messages(&update).find(|m| check(m)).cloned().expect("the message")
    }
}

fn messages(update: &TimelineUpdate) -> impl Iterator<Item = &TimelineMessage> {
    update.rows.iter().filter_map(|r| match r {
        TimelineRow::Message { message } => Some(message),
        _ => None,
    })
}

fn text_of(message: &TimelineMessage) -> Option<&str> {
    match &message.content {
        MessageContent::Text { plain, .. } => Some(plain),
        _ => None,
    }
}

/// Xenia on both ends: every device has OMEMO 2.
const OMEMO: EncryptionState = EncryptionState::Encrypted { protocol: EncryptionProtocol::Omemo2 };

/// Two accounts of one device that are each other's contacts, through the Messenger.
async fn contacts(app: &App, alice: &AccountInfo, bob: &AccountInfo) {
    app.messenger.start_direct_chat(alice.id.clone(), address("bob")).await.expect("starts a chat");
    app.conversation_until(&bob.id, &address("alice"), "alice's request", |r| r.is_invite).await;
    app.messenger.accept_invite(chat(bob, "alice")).await.expect("accepts");
    // Alice asked first, so bob's request back is accepted on its own: no invitation stays.
    app.conversation_until(&alice.id, &address("bob"), "bob in alice's list", |r| !r.is_invite).await;
    // Bob's device publishes its keys just after signing in; the chat shows encrypted once it has.
    app.conversation_until(&alice.id, &address("bob"), "bob's device", |r| r.encryption == OMEMO).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_xmpp_accounts_share_one_list_and_talk_with_omemo() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    server.create_user("bob").await;
    let app = App::start(&server).await;
    let alice = app.sign_in("alice").await;
    let bob = app.sign_in("bob").await;
    assert_eq!((alice.network, alice.state), (Network::Xmpp, AccountState::SignedIn));
    assert!(alice.capabilities.device_trust && alice.capabilities.encryption == Some(EncryptionProtocol::Omemo));
    let work = app.messenger.clone().add_category("Work".into(), 1, "briefcase".into()).await.expect("category");
    app.messenger.clone().set_account_category(alice.id.clone(), Some(work.id.clone())).await.expect("filed");

    contacts(&app, &alice, &bob).await;
    // In the background: a new message deserves a notification.
    app.messenger.set_notification_context(crate::notifications::NotificationContext {
        is_active: false,
        open_conversation: None,
        rooms_notify_for_all: true,
    });
    app.messenger
        .send_message(chat(&alice, "bob"), compose_message("hello *bob*".into(), Vec::new()))
        .await
        .expect("sends");
    let at_bob = app
        .conversation_until(&bob.id, &address("alice"), "the message at bob", |r| {
            matches!(&r.preview, RoomPreview::Message { body: Body::Text { text }, .. } if text == "hello bob")
                && r.encryption == OMEMO
                && r.is_unread
        })
        .await;
    assert!(at_bob.is_direct && at_bob.is_dm);
    let announced = {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let found = app.heard.incoming.lock().expect("lock").iter().find(|m| m.account_id == bob.id).cloned();
            if let Some(found) = found {
                break found;
            }
            assert!(tokio::time::Instant::now() < deadline, "no notification");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    assert_eq!(announced.room_id, address("alice"));
    assert_eq!(announced.body, Body::Text { text: "hello bob".into() });
    assert_eq!(announced.sender_id.as_deref(), Some(address("alice").as_str()));
    assert!(announced.event_id.as_deref().is_some_and(|e| e.starts_with('m')));

    // Together: both accounts' chats. By account: one each. The Work category: alice's only.
    let state = app.list_until("both rows", |s| s.together.rows.len() + s.together.pins.len() == 2).await;
    let accounts: Vec<&AccountId> = state.together.rows.iter().map(|r| &r.account_id).collect();
    assert!(accounts.contains(&&alice.id) && accounts.contains(&&bob.id));
    assert_eq!(state.accounts.len(), 2);
    assert!(state.accounts.iter().all(|a| a.is_loaded && a.list.rows.len() == 1));
    let category = state.categories.iter().find(|c| c.category_id == work.id).expect("the category");
    assert_eq!(category.list.rows.iter().map(|r| &r.account_id).collect::<Vec<_>>(), [&alice.id]);
    assert_eq!(state.together.unread.chats, 1, "bob's unread chat counts once");

    // Timelines follow corrections, reactions and retractions.
    let bob_rows = Arc::new(Rows::default());
    let bob_view = app
        .messenger
        .timeline(chat(&bob, "alice"), TimelineFocus::Live, Arc::clone(&bob_rows) as Arc<dyn TimelineListener>)
        .await
        .expect("opens");
    let hello = bob_rows.message_until("hello", |m| text_of(m) == Some("hello bob")).await;
    assert!(!hello.is_own);
    let MessageContent::Text { blocks, .. } = &hello.content else { panic!("text") };
    assert!(blocks[0].spans().iter().any(|s| s.bold && s.text == "bob"));
    assert_eq!(bob_rows.until("encryption", |u| u.encryption == OMEMO).await.encryption, OMEMO);

    let alice_rows = Arc::new(Rows::default());
    let alice_view = app
        .messenger
        .timeline(chat(&alice, "bob"), TimelineFocus::Live, Arc::clone(&alice_rows) as Arc<dyn TimelineListener>)
        .await
        .expect("opens");
    let mine = alice_rows.message_until("my message", |m| m.is_own && text_of(m) == Some("hello bob")).await;
    assert!(mine.can_edit && mine.can_redact);
    alice_view.edit(mine.id.clone(), compose_message("hello _bob_, again".into(), Vec::new())).await.expect("edits");
    let edited = bob_rows.message_until("the correction", |m| text_of(m) == Some("hello bob, again")).await;
    assert!(edited.is_edited);
    assert_eq!(edited.id, hello.id, "the same row");

    bob_view.toggle_reaction(hello.id.clone(), "👍".into()).await.expect("reacts");
    let reacted = alice_rows
        .message_until("bob's reaction", |m| m.id == mine.id && m.reactions.iter().any(|r| r.key == "👍" && !r.is_mine))
        .await;
    assert_eq!(reacted.reactions[0].count, 1);

    bob_view.send(compose_message("see you".into(), Vec::new()), Some(hello.id.clone())).await.expect("replies");
    let reply = alice_rows.message_until("the reply", |m| text_of(m) == Some("see you")).await;
    let quoted = reply.reply.expect("a reply");
    assert!(quoted.is_own);
    assert_eq!(quoted.event_id, mine.id);

    alice_view.delete(mine.id.clone()).await.expect("retracts");
    bob_rows.message_until("the retraction", |m| m.id == hello.id && m.content == MessageContent::Deleted).await;

    // Bob read it: alice's newest message shows read.
    bob_view.mark_read().await;
    app.conversation_until(&bob.id, &address("alice"), "read", |r| !r.is_unread).await;

    // Search finds what this device has.
    let search = app
        .messenger
        .search_messages(
            "see".into(),
            crate::search::SearchScope::Accounts { accounts: vec![bob.id.clone()], kind: None },
            crate::search::SearchFilters::default(),
        )
        .await
        .expect("searches");
    let hits = search.next_batch().await.expect("a batch").expect("hits");
    assert!(hits.iter().any(|h| h.text == "see you" && h.room_id == address("alice") && h.is_own), "{hits:?}");

    // Device trust: both of alice's views of bob, and her own device.
    let identities = app.messenger.encryption_identities(chat(&alice, "bob")).await.expect("devices");
    assert!(identities.iter().any(|i| i.owner == address("bob") && !i.is_mine && i.is_active));
    assert!(identities.iter().any(|i| i.is_mine));

    // Rows say how far the sending device is trusted, and follow later decisions about it.
    assert_eq!(hello.sender_trust, SenderTrust::Trusted, "blind trust before verification");
    assert_eq!(mine.sender_trust, SenderTrust::NotApplicable, "sent from this device");
    assert_eq!(reply.sender_trust, SenderTrust::Trusted);
    let phone = identities.iter().find(|i| i.owner == address("bob")).expect("bob's device");
    for (decided, shown) in
        [(IdentityTrust::Distrusted, SenderTrust::Untrusted), (IdentityTrust::Verified, SenderTrust::Verified)]
    {
        app.messenger
            .set_identity_trust(alice.id.clone(), phone.owner.clone(), phone.device_id.clone(), decided)
            .await
            .expect("decides");
        alice_rows.message_until("the new trust", |m| m.id == reply.id && m.sender_trust == shown).await;
    }
    drop((alice_view, bob_view));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_field_checks_the_server_before_the_password() {
    use super::onboarding::{XmppServerCheck, check_server};
    let server = quark_or_skip!(Options::default());
    let app = App::start(&server).await;
    let ready = XmppServerCheck::Ready { can_sign_up: true };
    assert_eq!(app.messenger.check_xmpp_server(address("someone")).await, ready);
    assert_eq!(app.messenger.check_xmpp_server(format!("xmpp:{DOMAIN}")).await, ready, "a bare domain");
    assert_eq!(app.messenger.check_xmpp_server("someone@".into()).await, XmppServerCheck::InvalidAddress);
    assert!(app.messenger.accounts().is_empty(), "nothing was signed in to");

    // Signing in's own verifier: the test CA isn't one the platform trusts.
    let untrusted = Reach { trust: None, ..reach(&server) };
    assert_eq!(check_server(&app.config, &untrusted, &address("someone")).await, XmppServerCheck::CertificateInvalid);
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("binds").local_addr().expect("addr").port();
    let nowhere = Reach {
        server: Some(xenia_xmpp::ServerAddress {
            host: "127.0.0.1".into(),
            port: closed,
            transport: xenia_xmpp::Transport::StartTls,
        }),
        ..reach(&server)
    };
    assert_eq!(check_server(&app.config, &nowhere, &address("someone")).await, XmppServerCheck::Unreachable);
    assert_eq!(check_server(&app.config, &reach(&server), "x@elsewhere.test").await, XmppServerCheck::NotAServer);
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_up_openly_and_with_an_invitation() {
    let open = quark_or_skip!(Options::default());
    let app = App::start(&open).await;
    let sign_up = |username: &str, password: &str| AccountCredentials::XmppSignUp {
        server: DOMAIN.into(),
        username: username.into(),
        password: password.into(),
        invite_token: None,
    };
    let made = app.messenger.clone().add_account(sign_up("newbie", PASSWORD), appearance("")).await.expect("signs up");
    assert_eq!((made.network, made.state), (Network::Xmpp, AccountState::SignedIn));
    assert_eq!(made.address.as_deref(), Some(address("newbie").as_str()));
    assert_eq!(
        app.messenger.clone().add_account(sign_up("newbie", PASSWORD), appearance("")).await,
        Err(XeniaError::UsernameTaken)
    );
    assert_eq!(
        app.messenger.clone().add_account(sign_up("weakling", "short"), appearance("")).await,
        Err(XeniaError::WeakPassword)
    );
    assert_eq!(app.messenger.accounts().len(), 1, "failures leave nothing behind");

    let invite_only = quark_or_skip!(Options { sign_up: Some("invite"), ..Options::default() });
    let app = App::start(&invite_only).await;
    let closed = AccountCredentials::XmppSignUp {
        server: DOMAIN.into(),
        username: "carol".into(),
        password: PASSWORD.into(),
        invite_token: None,
    };
    assert_eq!(app.messenger.clone().add_account(closed, appearance("")).await, Err(XeniaError::RegistrationClosed));
    let link = invite_only.account_invite().await;
    assert!(matches!(
        crate::networks::xmpp::onboarding::parse_onboarding_link(link.clone()),
        Some(crate::networks::xmpp::onboarding::OnboardingLink::SignUp { is_invite: true, .. })
    ));
    let carol = app
        .messenger
        .clone()
        .sign_up_with_link(link.clone(), "carol".into(), PASSWORD.into(), appearance("Carol"))
        .await
        .expect("signs up with the invite");
    assert_eq!(carol.address.as_deref(), Some(address("carol").as_str()));
    assert_eq!(
        app.messenger.clone().sign_up_with_link(link, "dave".into(), PASSWORD.into(), appearance("")).await,
        Err(XeniaError::InviteInvalid),
        "single use"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_code_makes_both_contacts_without_asking() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    server.create_user("bob").await;
    let app = App::start(&server).await;
    let alice = app.sign_in("alice").await;
    let bob = app.sign_in("bob").await;
    let link = app.messenger.contact_link(alice.id.clone()).await.expect("my code");
    assert!(matches!(
        crate::networks::xmpp::onboarding::parse_onboarding_link(link.clone()),
        Some(crate::networks::xmpp::onboarding::OnboardingLink::Contact { is_invite: true, .. })
    ));
    let opened = app.messenger.redeem_contact_link(bob.id.clone(), link).await.expect("redeems");
    assert_eq!(opened, chat(&bob, "alice"));
    app.messenger.send_message(opened, compose_message("found you".into(), Vec::new())).await.expect("sends");
    let at_alice = app
        .conversation_until(
            &alice.id,
            &address("bob"),
            "bob's message",
            |r| matches!(&r.preview, RoomPreview::Message { body: Body::Text { text }, .. } if text == "found you"),
        )
        .await;
    assert!(!at_alice.is_invite, "pre-approved: nobody had to accept");
}

/// The push wake-ups the gateway got.
async fn wakeups(gateway: &PushGateway, n: usize) -> Vec<serde_json::Value> {
    gateway.wait_for(n).await
}

#[tokio::test(flavor = "multi_thread")]
async fn pushes_go_through_the_app_server_and_the_extension_fetches_them() {
    let gateway = PushGateway::start().await;
    let server = quark_or_skip!(Options { push_gateway: Some(gateway.url.clone()), ..Options::default() });
    server.create_user("alice").await;
    server.create_user("bob").await;
    // Alice's phone, and bob somewhere else.
    let phone = App::start(&server).await;
    let alice = phone.sign_in("alice").await;
    let elsewhere = App::start(&server).await;
    let bob = elsewhere.sign_in("bob").await;
    phone.messenger.start_direct_chat(alice.id.clone(), address("bob")).await.expect("chat");
    elsewhere.conversation_until(&bob.id, &address("alice"), "the request", |r| r.is_invite).await;
    elsewhere.messenger.accept_invite(chat(&bob, "alice")).await.expect("accepts");
    phone.conversation_until(&alice.id, &address("bob"), "bob", |r| !r.is_invite && r.encryption == OMEMO).await;

    let registration = PushRegistration {
        push_key: TOKEN.into(),
        app_id: "dev.xenia.matrix.ios.dev".into(),
        gateway_url: "https://xenia-push-gateway.vercel.app/_matrix/push/v1/notify".into(),
        app_name: "Xenia".into(),
        device_name: "iPhone".into(),
        lang: "en".into(),
    };
    phone.messenger.clone().register_push(registration).await.expect("registers");
    assert!(phone.messenger.accounts()[0].capabilities.push, "the server has an app server");

    // The phone goes to the background; bob writes.
    phone.messenger.pause().await;
    elsewhere
        .messenger
        .send_message(chat(&bob, "alice"), compose_message("wake up".into(), Vec::new()))
        .await
        .expect("sends");
    let woken = wakeups(&gateway, 1).await;
    let wake = &woken[0];
    assert_eq!(wake["account"], alice.id.as_str(), "labeled with the account ID");
    assert_eq!(wake["topic"], "dev.xenia.matrix");
    assert_eq!(wake["environment"], "sandbox");
    assert_eq!(wake["token"], TOKEN);
    let raw = wake.to_string();
    assert!(!raw.contains("alice@") && !raw.contains("wake up"), "no address, no text: {raw}");

    // The notification extension takes the account while the app is away.
    let label = phone.label(&alice.id);
    let secrets: Arc<dyn SecretStore> = Arc::clone(&phone.secrets) as Arc<dyn SecretStore>;
    let extension = super::extension::open(&phone.config, &secrets, label.clone(), &phone.reach)
        .await
        .expect("opens")
        .expect("signed in");
    let fetched = extension.fetch(true).await;
    assert!(!fetched.gave_up);
    let message = fetched.messages.iter().find(|m| m.message.body == Body::Text { text: "wake up".into() });
    let message = message.unwrap_or_else(|| panic!("the message: {fetched:?}"));
    assert_eq!(message.message.room_id, address("bob"));
    assert_eq!(message.message.account_id, alice.id);
    assert!(message.message.is_direct && !message.is_quiet);

    // Sharing from the sheet sends with the session for a moment, encrypted.
    extension
        .send(&address("bob"), &[crate::share::Step::Text("from the share sheet".into())], &|_| {})
        .await
        .expect("shares");
    elsewhere
        .conversation_until(&bob.id, &address("alice"), "the share", |r| {
            matches!(&r.preview, RoomPreview::Message { body: Body::Text { text }, .. } if text == "from the share sheet")
        })
        .await;

    // Back in front: the app holds the account again, and the extension gives up at once.
    phone.messenger.resume().await;
    phone.list_until("connected again", |_| true).await;
    let started = std::time::Instant::now();
    let busy = extension.fetch(true).await;
    assert!(busy.gave_up && busy.messages.is_empty());
    assert!(started.elapsed() < Duration::from_secs(5), "gave up quickly: {:?}", started.elapsed());
    // The app itself has the message.
    phone
        .conversation_until(&alice.id, &address("bob"), "the message in the app", |r| {
            matches!(&r.preview, RoomPreview::Message { body: Body::Text { .. }, .. })
        })
        .await;

    // Removing the account stops its pushes.
    phone.messenger.clone().remove_account(alice.id.clone()).await.expect("removes");
    assert!(phone.messenger.accounts().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_device_after_verifying_needs_a_decision_before_sending() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    server.create_user("bob").await;
    let app = App::start(&server).await;
    let alice = app.sign_in("alice").await;
    let bob = app.sign_in("bob").await;
    contacts(&app, &alice, &bob).await;
    let to_bob = chat(&alice, "bob");
    app.messenger.send_message(to_bob.clone(), compose_message("first".into(), Vec::new())).await.expect("sends");

    // Alice compares fingerprints with bob's phone and marks it verified.
    let phone = app
        .messenger
        .encryption_identities(to_bob.clone())
        .await
        .expect("devices")
        .into_iter()
        .find(|i| i.owner == address("bob"))
        .expect("bob's device");
    app.messenger
        .set_identity_trust(alice.id.clone(), phone.owner.clone(), phone.device_id.clone(), IdentityTrust::Verified)
        .await
        .expect("verifies");

    // Bob signs in on a tablet: a device alice hasn't decided about.
    let tablet = App::start(&server).await;
    tablet.sign_in("bob").await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let new_device = loop {
        let identities = app.messenger.encryption_identities(to_bob.clone()).await.expect("devices");
        if let Some(found) =
            identities.into_iter().find(|i| i.owner == address("bob") && i.device_id != phone.device_id)
        {
            break found;
        }
        assert!(tokio::time::Instant::now() < deadline, "alice never saw the tablet");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let refused = app.messenger.send_message(to_bob.clone(), compose_message("second".into(), Vec::new())).await;
    let Err(XeniaError::UndecidedDevices { identities }) = refused else {
        panic!("expected undecided devices: {refused:?}")
    };
    let undecided = identities.iter().find(|i| i.device_id == new_device.device_id).expect("the tablet");
    assert_eq!(undecided.trust, IdentityTrust::NeedsDecision);
    assert!(!undecided.fingerprint.is_empty() && !undecided.is_mine);

    // Accepting it (without verifying) lets the message go.
    app.messenger
        .set_identity_trust(
            alice.id.clone(),
            undecided.owner.clone(),
            undecided.device_id.clone(),
            IdentityTrust::Undecided,
        )
        .await
        .expect("accepts");
    app.messenger.send_message(to_bob, compose_message("second".into(), Vec::new())).await.expect("sends now");
}

/// Two devices' accounts (or two accounts on one device) that are contacts.
async fn contacts_across(a: &App, alice: &AccountInfo, b: &App, bob: &AccountInfo) {
    a.messenger.start_direct_chat(alice.id.clone(), address("bob")).await.expect("chat");
    b.conversation_until(&bob.id, &address("alice"), "the request", |r| r.is_invite).await;
    b.messenger.accept_invite(chat(bob, "alice")).await.expect("accepts");
    a.conversation_until(&alice.id, &address("bob"), "bob", |r| !r.is_invite).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_extensions_send_while_the_app_runs_goes_out_from_the_app_encrypted() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    server.create_user("bob").await;
    let phone = App::start(&server).await;
    let alice = phone.sign_in("alice").await;
    let elsewhere = App::start(&server).await;
    let bob = elsewhere.sign_in("bob").await;
    contacts_across(&phone, &alice, &elsewhere, &bob).await;
    phone.conversation_until(&alice.id, &address("bob"), "an encrypted chat", |r| r.encryption == OMEMO).await;

    // The app is in front and holds the session: the share sheet can't connect, so what it
    // would send waits in the outbox, inside the data folder.
    let extension = phone.extension(&alice.id).await;
    let steps = [crate::share::Step::Text("shared while open".into())];
    let delivery = extension.send(&address("bob"), &steps, &|_| {}).await.expect("decides");
    assert_eq!(delivery, super::extension::Delivery::AppHasSession);
    extension.hand_off(&address("bob"), &steps).await.expect("hands off");
    assert_eq!(phone.outbox_entries(), 1);

    // The extension tells the app, which sends it as it sends anything: encrypted.
    phone.messenger.send_handed_off().await;
    elsewhere
        .conversation_until(&bob.id, &address("alice"), "the share", |r| {
            says(r, "shared while open") && r.encryption == OMEMO
        })
        .await;
    eventually("an empty outbox", || phone.outbox_entries() == 0).await;
    let rows = Arc::new(Rows::default());
    let _view = elsewhere
        .messenger
        .timeline(chat(&bob, "alice"), TimelineFocus::Live, Arc::clone(&rows) as Arc<dyn TimelineListener>)
        .await
        .expect("opens");
    rows.until("encrypted rows", |u| {
        u.encryption == OMEMO && messages(u).any(|m| text_of(m) == Some("shared while open"))
    })
    .await;

    // A reply typed into a notification, with nobody telling the app: it finds it by itself.
    extension.reply(&address("bob"), "replied from a notification".into()).await.expect("handed off");
    elsewhere
        .conversation_until(&bob.id, &address("alice"), "the reply", |r| says(r, "replied from a notification"))
        .await;
    eventually("an empty outbox again", || phone.outbox_entries() == 0).await;

    // Removing the account takes what it handed over with it.
    extension.hand_off(&address("bob"), &[crate::share::Step::Text("never sent".into())]).await.expect("hands off");
    phone.messenger.clone().remove_account(alice.id.clone()).await.expect("removes");
    assert_eq!(phone.outbox_entries(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_read_receipts_setting_reaches_the_account_and_its_extensions() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    let app = App::start(&server).await;
    let alice = app.sign_in("alice").await;
    assert!(app.extension(&alice.id).await.sends_receipts(), "on by default");
    app.messenger.set_send_read_receipts(false);
    let state = std::path::Path::new(&app.config.data_dir).join("xmpp").join(alice.id.as_str()).join("state.json");
    eventually("the setting saved", || {
        std::fs::read_to_string(&state).is_ok_and(|s| s.contains("\"send_receipts\":false"))
    })
    .await;
    assert!(!app.extension(&alice.id).await.sends_receipts());
    // A relaunch starts from the app's setting again.
    app.messenger.set_send_read_receipts(true);
    eventually("on again", || std::fs::read_to_string(&state).is_ok_and(|s| s.contains("\"send_receipts\":true")))
        .await;
}

async fn say(app: &App, to: ConversationRef, text: &str) {
    app.messenger.send_message(to, compose_message(text.into(), Vec::new())).await.expect("sends");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_receipts_off_what_one_device_reads_is_read_on_the_others_and_not_announced() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    server.create_user("bob").await;
    let phone = App::start(&server).await;
    let at_phone = phone.sign_in("alice").await;
    let laptop = App::start(&server).await;
    let at_laptop = laptop.sign_in("alice").await;
    let tablet = App::start(&server).await;
    let at_tablet = tablet.sign_in("alice").await;
    for app in [&phone, &laptop, &tablet] {
        app.messenger.set_send_read_receipts(false);
    }
    let elsewhere = App::start(&server).await;
    let bob = elsewhere.sign_in("bob").await;
    contacts_across(&phone, &at_phone, &elsewhere, &bob).await;
    let bob_id = address("bob");

    say(&elsewhere, chat(&bob, "alice"), "one").await;
    for (app, account) in [(&phone, &at_phone), (&laptop, &at_laptop)] {
        app.conversation_until(&account.id, &bob_id, "one, unread", |r| says(r, "one") && r.is_unread).await;
    }
    laptop.messenger.mark_read(chat(&at_laptop, "bob")).await.expect("reads");
    phone.conversation_until(&at_phone.id, &bob_id, "read on the laptop", |r| says(r, "one") && !r.is_unread).await;

    // The phone goes to the background. What the laptop reads meanwhile isn't announced when the
    // phone's notification extension fetches; what nobody read yet is.
    phone.messenger.pause().await;
    say(&elsewhere, chat(&bob, "alice"), "two").await;
    laptop.conversation_until(&at_laptop.id, &bob_id, "two", |r| says(r, "two")).await;
    laptop.messenger.mark_read(chat(&at_laptop, "bob")).await.expect("reads");
    tablet
        .conversation_until(&at_tablet.id, &bob_id, "two read on the laptop", |r| says(r, "two") && !r.is_unread)
        .await;
    say(&elsewhere, chat(&bob, "alice"), "three").await;
    tablet.conversation_until(&at_tablet.id, &bob_id, "three", |r| says(r, "three") && r.is_unread).await;
    let fetched = phone.extension(&at_phone.id).await.fetch(true).await;
    let texts: Vec<Body> = fetched.messages.iter().map(|m| m.message.body.clone()).collect();
    assert!(texts.contains(&Body::Text { text: "three".into() }), "{texts:?}");
    assert!(!texts.contains(&Body::Text { text: "two".into() }), "read on the laptop: {texts:?}");

    // Back in front, the phone agrees: one unread.
    phone.messenger.resume().await;
    let row = phone.conversation_until(&at_phone.id, &bob_id, "three on the phone", |r| says(r, "three")).await;
    assert_eq!(row.unread_count, 1, "{row:?}");
    let announced =
        phone.heard.incoming.lock().expect("lock").iter().any(|m| m.body == Body::Text { text: "two".into() });
    assert!(!announced, "two was read on the laptop");
    laptop.messenger.mark_read(chat(&at_laptop, "bob")).await.expect("reads");
    phone.conversation_until(&at_phone.id, &bob_id, "all read", |r| says(r, "three") && !r.is_unread).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn group_invitations_survive_a_relaunch_and_owners_rename_for_everyone() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    server.create_user("bob").await;
    let app = App::start(&server).await;
    let alice = app.sign_in("alice").await;
    let bob = app.sign_in("bob").await;
    let group =
        app.messenger.create_group(alice.id.clone(), "Book club".into(), vec![address("bob")]).await.expect("creates");
    let owned = app.conversation_until(&alice.id, &group.id, "the group", |r| r.name == "Book club").await;
    // Named as the room is, not by its address.
    app.conversation_until(&bob.id, &group.id, "the invitation", |r| r.is_invite && r.name == "Book club").await;

    let app = app.relaunch().await;
    let invited = app.conversation_until(&bob.id, &group.id, "the invitation, still", |r| r.is_invite).await;
    assert_eq!(invited.inviter_name.as_deref(), Some("alice"));
    let at_bob = ConversationRef::new(&bob.id, group.id.clone());
    eventually("bob connected again", || {
        app.messenger
            .accounts()
            .iter()
            .any(|a| a.id == bob.id && a.connection == crate::models::ConnectionState::Connected)
    })
    .await;
    app.messenger.accept_invite(at_bob.clone()).await.expect("accepts after the relaunch");
    app.conversation_until(&bob.id, &group.id, "joined", |r| !r.is_invite && r.renames_only_for_me).await;
    app.conversation_until(&alice.id, &group.id, "owned", |r| !r.renames_only_for_me).await;
    assert!(!owned.is_invite);

    // The owner renames the group for everyone in it, once bob is in the room to hear it.
    app.conversation_until(&alice.id, &group.id, "bob in the room", |r| r.member_count == 2).await;
    app.messenger.set_conversation_name(group.clone(), "Readers".into()).await.expect("renames");
    app.conversation_until(&alice.id, &group.id, "renamed", |r| r.name == "Readers").await;
    app.conversation_until(&bob.id, &group.id, "renamed for bob", |r| r.name == "Readers").await;

    // Bob isn't an owner: he renames only his bookmark.
    app.messenger.set_conversation_name(at_bob, "Alice's club".into()).await.expect("renames his");
    app.conversation_until(&bob.id, &group.id, "bob's name", |r| r.name == "Alice's club").await;
    let state = app.messenger.list_state();
    assert_eq!(row(&state, &alice.id, &group.id).map(|r| r.name).as_deref(), Some("Readers"));
}

#[tokio::test(flavor = "multi_thread")]
async fn pins_their_order_and_marked_unread_follow_the_account_to_its_other_devices() {
    let server = quark_or_skip!(Options::default());
    for user in ["alice", "bob", "carol"] {
        server.create_user(user).await;
    }
    let phone = App::start(&server).await;
    let at_phone = phone.sign_in("alice").await;
    let laptop = App::start(&server).await;
    let at_laptop = laptop.sign_in("alice").await;
    // Chats both devices have: messages to people with no devices yet go in the clear.
    for user in ["bob", "carol"] {
        phone.messenger.start_direct_chat(at_phone.id.clone(), address(user)).await.expect("chat");
        phone
            .messenger
            .send_message(chat(&at_phone, user), compose_message("hi".into(), Vec::new()))
            .await
            .expect("sends");
        laptop.conversation_until(&at_laptop.id, &address(user), "the chat on the laptop", |r| says(r, "hi")).await;
    }

    phone.messenger.set_pinned(chat(&at_phone, "bob"), true).await.expect("pins");
    phone.messenger.set_pinned(chat(&at_phone, "carol"), true).await.expect("pins");
    phone.messenger.arrange_pins(vec![chat(&at_phone, "carol"), chat(&at_phone, "bob")]).await.expect("arranges");
    // The two places arrive one at a time: carol's alone already puts her first.
    laptop
        .list_until("both pins on the laptop, in order, each with its place", |s| {
            let pins = s.accounts.iter().find(|a| a.account_id == at_laptop.id).map(|a| &a.list.pins);
            pins.is_some_and(|p| {
                p.iter().all(|r| r.pin_order.is_some())
                    && p.iter().map(|r| r.id.as_str()).eq([address("carol"), address("bob")].iter().map(String::as_str))
            })
        })
        .await;

    phone.messenger.set_marked_unread(chat(&at_phone, "bob"), true).await.expect("marks unread");
    laptop
        .conversation_until(&at_laptop.id, &address("bob"), "marked unread", |r| r.is_marked_unread && r.is_unread)
        .await;
    laptop.messenger.mark_read(chat(&at_laptop, "bob")).await.expect("reads");
    phone.conversation_until(&at_phone.id, &address("bob"), "read on the laptop", |r| !r.is_marked_unread).await;

    laptop.messenger.set_pinned(chat(&at_laptop, "carol"), false).await.expect("unpins");
    phone.conversation_until(&at_phone.id, &address("carol"), "unpinned", |r| !r.is_pinned).await;
}

/// A small PNG, `width` by `height`.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::DynamicImage::new_rgb8(width, height)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("encodes");
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn photos_get_small_thumbnails_the_server_searches_and_avatars_go() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    server.create_user("bob").await;
    let app = App::start(&server).await;
    let alice = app.sign_in("alice").await;
    let bob = app.sign_in("bob").await;
    contacts(&app, &alice, &bob).await;
    for (account, other) in [(&alice, "bob"), (&bob, "alice")] {
        app.messenger.set_conversation_encryption(chat(account, other), false).await.expect("in the clear");
    }
    app.conversation_until(&bob.id, &address("alice"), "in the clear", |r| {
        r.encryption == EncryptionState::NotEncrypted
    })
    .await;

    // A photo arrives whole; its thumbnail is small.
    let photo = app._dir.path().join("photo.png");
    std::fs::write(&photo, png(1600, 900)).expect("writes");
    let alice_rows = Arc::new(Rows::default());
    let alice_view = app
        .messenger
        .timeline(chat(&alice, "bob"), TimelineFocus::Live, Arc::clone(&alice_rows) as Arc<dyn TimelineListener>)
        .await
        .expect("opens");
    let attachment = crate::timeline::Attachment {
        path: photo.to_string_lossy().into_owned(),
        filename: "photo.png".into(),
        mimetype: "image/png".into(),
        size: std::fs::metadata(&photo).ok().map(|m| m.len()),
        width: Some(1600),
        height: Some(900),
        duration_ms: None,
        blurhash: None,
        caption: None,
        thumbnail_path: None,
    };
    alice_view.send_attachment(attachment, None).await.expect("sends the photo");
    let bob_rows = Arc::new(Rows::default());
    let _bob_view = app
        .messenger
        .timeline(chat(&bob, "alice"), TimelineFocus::Live, Arc::clone(&bob_rows) as Arc<dyn TimelineListener>)
        .await
        .expect("opens");
    let received = bob_rows.message_until("the photo", |m| matches!(m.content, MessageContent::Image { .. })).await;
    let MessageContent::Image { media, .. } = &received.content else { panic!("a photo") };
    let thumbnail =
        app.messenger.load_thumbnail(bob.id.clone(), media.source.clone(), 300, 300, true).await.expect("a thumbnail");
    let small = image::load_from_memory(&thumbnail).expect("decodes");
    assert_eq!((small.width(), small.height()), (320, 180));
    let again =
        app.messenger.load_thumbnail(bob.id.clone(), media.source.clone(), 300, 300, true).await.expect("cached");
    assert_eq!(again, thumbnail);

    // Words the server can read: found there and here, shown once.
    app.messenger
        .send_message(chat(&alice, "bob"), compose_message("pizza tonight?".into(), Vec::new()))
        .await
        .expect("sends");
    app.conversation_until(&bob.id, &address("alice"), "the question", |r| says(r, "pizza tonight?")).await;
    for scope in [
        crate::search::SearchScope::Conversation { conversation: chat(&bob, "alice") },
        crate::search::SearchScope::Accounts { accounts: vec![bob.id.clone()], kind: None },
    ] {
        let search = app
            .messenger
            .search_messages("pizza".into(), scope, crate::search::SearchFilters::default())
            .await
            .expect("searches");
        let mut hits = Vec::new();
        while let Some(batch) = Arc::clone(&search).next_batch().await.expect("a batch") {
            hits.extend(batch);
        }
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(hits[0].event_id.starts_with('m'), "this device's copy: {:?}", hits[0]);
        assert!(Arc::clone(&search).coverage().await.includes_server, "the server answered");
    }

    // An avatar, then none.
    app.messenger.set_avatar(alice.id.clone(), png(64, 64), "image/png".into()).await.expect("sets");
    let has_avatar = |app: &App| app.messenger.accounts().iter().any(|a| a.id == alice.id && a.avatar_url.is_some());
    eventually("the avatar", || has_avatar(&app)).await;
    app.messenger.remove_avatar(alice.id.clone()).await.expect("removes");
    eventually("no avatar", || !has_avatar(&app)).await;
    drop(alice_view);
}

#[test]
fn an_invite_page_speaks_only_for_its_own_server() {
    assert!(super::page_vouches_for("example.org", "example.org"));
    assert!(super::page_vouches_for("example.org", "chat.example.org"));
    assert!(super::page_vouches_for("invite.example.org", "example.org"));
    assert!(!super::page_vouches_for("evil.example", "example.org"));
    assert!(!super::page_vouches_for("example.org", "notexample.org"));
}

#[tokio::test(flavor = "multi_thread")]
async fn files_become_available_once_the_server_says_it_takes_them() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    let app = App::start(&server).await;
    let alice = app.sign_in("alice").await;
    let files = |app: &App| {
        let heard =
            app.heard.accounts.lock().expect("lock").iter().any(|a| a.id == alice.id && a.capabilities.attachments);
        heard && app.messenger.accounts().iter().any(|a| a.id == alice.id && a.capabilities.attachments)
    };
    eventually("the upload service, told to the app", || files(&app)).await;
    let app = app.relaunch().await;
    eventually("the upload service after a relaunch", || files(&app)).await;
}

/// Turns the test server's file sharing on or off, with a size limit in megabytes.
async fn file_sharing(server: &TestServer, on: bool, max_mb: u32) {
    let mut settings = server.ctl("settings.get", serde_json::json!({ "host": DOMAIN })).await;
    settings["files"]["on"] = on.into();
    settings["files"]["maxMb"] = max_mb.into();
    server.ctl("settings.set", serde_json::json!({ "host": DOMAIN, "settings": settings })).await;
}

fn file(dir: &std::path::Path, name: &str, mime: &str, bytes: &[u8]) -> crate::timeline::Attachment {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("writes");
    crate::timeline::Attachment {
        path: path.to_string_lossy().into_owned(),
        filename: name.into(),
        mimetype: mime.into(),
        size: Some(bytes.len() as u64),
        width: None,
        height: None,
        duration_ms: None,
        blurhash: None,
        caption: None,
        thumbnail_path: None,
    }
}

fn uploading(update: &TimelineUpdate) -> Vec<&TimelineMessage> {
    messages(update).filter(|m| m.id.starts_with('u')).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn files_show_while_they_upload_and_go_again_after_failing() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    server.create_user("bob").await;
    let app = App::start(&server).await;
    let alice = app.sign_in("alice").await;
    let bob = app.sign_in("bob").await;
    contacts(&app, &alice, &bob).await;
    let alice_rows = Arc::new(Rows::default());
    let alice_view = app
        .messenger
        .timeline(chat(&alice, "bob"), TimelineFocus::Live, Arc::clone(&alice_rows) as Arc<dyn TimelineListener>)
        .await
        .expect("opens");
    let bob_rows = Arc::new(Rows::default());
    let _bob_view = app
        .messenger
        .timeline(chat(&bob, "alice"), TimelineFocus::Live, Arc::clone(&bob_rows) as Arc<dyn TimelineListener>)
        .await
        .expect("opens");
    alice_rows.until("encrypted", |u| u.encryption == OMEMO).await;
    let dir = app._dir.path();

    // Encrypted: the photo goes, and shows as mine from the copy here, with nothing left uploading.
    let photo = file(dir, "photo.png", "image/png", &png(1200, 800));
    alice_view.send_attachment(photo.clone(), None).await.expect("sends the photo");
    std::fs::remove_file(&photo.path).expect("the app removes its file");
    let sent = alice_rows
        .message_until("my photo", |m| m.id.starts_with('m') && matches!(m.content, MessageContent::Image { .. }))
        .await;
    assert!(uploading(&alice_rows.last.lock().expect("lock").clone().expect("rows")).is_empty());
    let MessageContent::Image { media, .. } = &sent.content else { panic!("a photo") };
    let mine = app.messenger.load_media(alice.id.clone(), media.source.clone()).await.expect("my copy");
    assert_eq!(mine, png(1200, 800));
    let received = bob_rows.message_until("the photo", |m| matches!(m.content, MessageContent::Image { .. })).await;
    let MessageContent::Image { media, .. } = &received.content else { panic!("a photo") };
    let thumbnail = app.messenger.load_thumbnail(bob.id.clone(), media.source.clone(), 300, 300, true).await;
    assert!(thumbnail.is_ok_and(|t| !t.is_empty()), "a thumbnail of the decrypted photo");

    // The server stops taking files: the row stays, failed, showing from its copy, until it's
    // sent again or deleted.
    file_sharing(&server, false, 100).await;
    let notes = file(dir, "notes.txt", "text/plain", b"the plan");
    alice_view.send_attachment(notes, None).await.expect("kept to try again");
    let failed = alice_rows
        .message_until("the failed file", |m| m.id.starts_with('u') && m.send_state == SendState::Failed)
        .await;
    let MessageContent::File { source, .. } = &failed.content else { panic!("a file: {:?}", failed.content) };
    assert_eq!(app.messenger.load_media(alice.id.clone(), source.clone()).await.expect("the copy"), b"the plan");
    let extra = file(dir, "extra.txt", "text/plain", b"not this one");
    alice_view.send_attachment(extra, None).await.expect("kept to try again");
    let both = alice_rows
        .until("two failed", |u| uploading(u).iter().filter(|m| m.send_state == SendState::Failed).count() == 2)
        .await;
    let extra_row = uploading(&both).into_iter().find(|m| m.id != failed.id).expect("the second").id.clone();
    alice_view.delete(extra_row.clone()).await.expect("deletes");
    alice_rows.until("one left", |u| uploading(u).len() == 1).await;

    file_sharing(&server, true, 100).await;
    alice_view.retry(failed.id.clone()).await.expect("tries again");
    alice_rows
        .until("sent at last", |u| {
            uploading(u).is_empty()
                && messages(u)
                    .any(|m| matches!(&m.content, MessageContent::File { filename, .. } if filename == "notes.txt"))
        })
        .await;
    bob_rows
        .message_until(
            "the file",
            |m| matches!(&m.content, MessageContent::File { filename, .. } if filename == "notes.txt"),
        )
        .await;

    // Over the server's limit: refused with the limit, and nothing stays behind.
    file_sharing(&server, true, 1).await;
    let big = file(dir, "big.bin", "application/octet-stream", &vec![7u8; 2 * 1024 * 1024]);
    let refused = alice_view.send_attachment(big, None).await;
    assert!(matches!(refused, Err(XeniaError::FileTooLarge { max_bytes }) if max_bytes <= 1024 * 1024), "{refused:?}");
    alice_rows.until("nothing uploading", |u| uploading(u).is_empty()).await;
}

// Files that hadn't gone when the conversation closed vanished from it, and their copies stayed
// in the media folder for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_had_not_gone_shows_again_after_a_relaunch() {
    let server = quark_or_skip!(Options::default());
    server.create_user("alice").await;
    server.create_user("bob").await;
    let app = App::start(&server).await;
    let alice = app.sign_in("alice").await;
    let bob = app.sign_in("bob").await;
    contacts(&app, &alice, &bob).await;
    let rows = Arc::new(Rows::default());
    let listener = Arc::clone(&rows) as Arc<dyn TimelineListener>;
    let view = app.messenger.timeline(chat(&alice, "bob"), TimelineFocus::Live, listener).await.expect("opens");
    rows.until("encrypted", |u| u.encryption == OMEMO).await;

    file_sharing(&server, false, 100).await;
    let notes = file(app._dir.path(), "notes.txt", "text/plain", b"the plan");
    view.send_attachment(notes, None).await.expect("kept to try again");
    rows.message_until("the failed file", |m| m.id.starts_with('u') && m.send_state == SendState::Failed).await;
    drop(view);

    let uploads = super::session::media_folder(&app.config, &alice.id).join("uploads");
    let orphan = uploads.join("0123456789abcdef0123456789abcdef");
    let lost = uploads.join("fedcba9876543210fedcba9876543210.json");
    std::fs::write(&orphan, b"left by a crash").expect("writes");
    std::fs::write(&lost, b"{}").expect("writes");

    file_sharing(&server, true, 100).await;
    let app = app.relaunch().await;
    let rows = Arc::new(Rows::default());
    let listener = Arc::clone(&rows) as Arc<dyn TimelineListener>;
    let view = app.messenger.timeline(chat(&alice, "bob"), TimelineFocus::Live, listener).await.expect("opens");
    let failed = rows
        .message_until("the file again", |m| {
            m.id.starts_with('u')
                && m.send_state == SendState::Failed
                && matches!(&m.content, MessageContent::File { filename, .. } if filename == "notes.txt")
        })
        .await;
    assert!(!orphan.exists() && !lost.exists(), "what no file on its way owns is gone");
    // Tried again until the server has said it takes files: until then the file stays, failed.
    let sent = |u: &TimelineUpdate| {
        uploading(u).is_empty()
            && messages(u)
                .any(|m| matches!(&m.content, MessageContent::File { filename, .. } if filename == "notes.txt"))
    };
    let deadline = tokio::time::Instant::now() + WAIT;
    while !rows.last.lock().expect("lock").as_ref().is_some_and(sent) {
        assert!(tokio::time::Instant::now() < deadline, "never sent");
        view.retry(failed.id.clone()).await.expect("kept to try again");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let left: Vec<_> = std::fs::read_dir(&uploads).expect("reads").flatten().map(|e| e.file_name()).collect();
    assert!(left.is_empty(), "nothing left on its way: {left:?}");
}
