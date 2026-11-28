//! Private messages in rooms, room passwords, the outbox, DNS discovery and peer capabilities
//! against a real Quark server.

mod common;

use std::{io, sync::Arc, time::Duration};

use common::{Client, TestServer};
use futures_util::future::BoxFuture;
use xenia_xmpp::{
    BareJid, Bookmark, ConversationKind, ConversationMark, EncryptionState, Jid, RoomOptions, SendOptions, SendState,
    SrvRecord, SrvResolver, XmppEvent,
};

fn room(name: &str) -> BareJid {
    BareJid::new(&format!("{name}@rooms.{}", common::DOMAIN)).expect("room")
}

async fn pair(server: &TestServer) -> (Client, Client) {
    server.create_user("alice").await;
    server.create_user("bob").await;
    let mut alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    common::befriend(&mut alice, &mut bob).await;
    (alice, bob)
}

async fn wait_in_room(client: &mut Client, room: &BareJid, nick: &str) {
    let account = client.account.clone();
    let (room, nick) = (room.clone(), nick.to_owned());
    client
        .wait_for("occupant", |e| {
            matches!(e, XmppEvent::OccupantsChanged { room: r } if *r == room)
                .then(|| account.occupants(&room))
                .filter(|o| o.iter().any(|o| o.nick == nick))
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn private_messages_in_a_room_are_their_own_conversation() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    let mut laptop = server.connect_device("alice", "alice-laptop").await;
    let lobby = room("lobby");
    let open = RoomOptions { members_only: false, non_anonymous: false, ..RoomOptions::default() };
    alice.account.create_room(&lobby, "alice", open).await.expect("creates");
    bob.account.join_room(&lobby, "bob", None).await.expect("joins");
    wait_in_room(&mut alice, &lobby, "bob").await;

    let to_bob = Jid::new(&format!("{lobby}/bob")).expect("occupant");
    let sent = alice.account.send_message(&to_bob, "psst", SendOptions::default()).await.expect("sends");
    assert_eq!(sent.conversation, to_bob);
    let from_alice = Jid::new(&format!("{lobby}/alice")).expect("occupant");
    let got = bob.wait_for_body_in(&from_alice, "psst").await;
    assert!(!got.is_outgoing);
    assert_eq!(got.sender.nick.as_deref(), Some("alice"));
    let conversation = bob.account.conversation(&from_alice).await.expect("reads").expect("exists");
    assert_eq!(conversation.kind, ConversationKind::Private);
    assert_eq!(conversation.name.as_deref(), Some("alice"));
    assert_eq!(bob.account.encryption_state(&from_alice).await.expect("state"), EncryptionState::Unavailable);

    bob.account.send_message(&from_alice, "what?", SendOptions::default()).await.expect("replies");
    alice.wait_for_body_in(&to_bob, "what?").await;
    let room_history = alice.account.messages(&lobby, None, 10).await.expect("page").messages;
    assert!(room_history.is_empty(), "private messages stay out of the room: {room_history:?}");

    // The laptop isn't in the room: it gets no copies (XEP-0280 §6). A one-to-one message sent
    // after them arrives after them, so by then any copy would have been seen.
    alice.account.send_message(&bob.jid(), "unrelated", SendOptions::default()).await.expect("sends");
    laptop.wait_for_body(&bob.jid(), "unrelated").await;
    let conversations = laptop.account.conversations(0, 50).await.expect("list");
    assert!(conversations.iter().all(|c| c.kind != ConversationKind::Private), "{conversations:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn room_passwords_live_in_the_secret_store_and_the_bookmark() {
    let server = quark_or_skip!();
    let (alice, bob) = pair(&server).await;
    let vault = room("vault");
    let locked = RoomOptions { members_only: false, password: Some("open sesame".into()), ..RoomOptions::default() };
    alice.account.create_room(&vault, "alice", locked).await.expect("creates");
    assert!(matches!(bob.account.join_room(&vault, "bob", None).await, Err(xenia_xmpp::XmppError::PasswordRequired)));
    bob.account.join_room(&vault, "bob", Some("open sesame")).await.expect("joins with the password");

    // Not in the database: only the secret store has it.
    let data = server.dir.path().join("clients").join("bob");
    for file in ["xmpp.sqlite3", "xmpp.sqlite3-wal"] {
        if let Ok(bytes) = std::fs::read(data.join(file)) {
            assert!(!bytes.windows(11).any(|w| w == b"open sesame"), "{file} holds the password");
        }
    }

    // Rejoining after the app was killed uses the stored password.
    bob.account.simulate_connection_loss();
    drop(bob);
    let mut bob = server.connect("bob").await;
    bob.wait_for("rejoined", |e| matches!(e, XmppEvent::RoomJoined { room } if *room == vault).then_some(())).await;

    // The bookmark carries it to a new device, whose secret store starts empty.
    let bookmark =
        Bookmark { room: vault.clone(), name: None, nick: Some("bob".into()), autojoin: true, password: None };
    bob.account.set_bookmark(&bookmark).await.expect("saves");
    assert_eq!(
        bob.account.bookmarks().await.expect("list").first().and_then(|b| b.password.clone()).as_deref(),
        Some("open sesame")
    );
    bob.account.leave_room(&vault).await.expect("leaves");
    bob.account.disconnect().await;
    let mut phone = server.connect_device("bob", "bob-new-phone").await;
    phone.wait_for("autojoin", |e| matches!(e, XmppEvent::RoomJoined { room } if *room == vault).then_some(())).await;
    assert_eq!(
        phone.account.bookmarks().await.expect("list").first().and_then(|b| b.password.clone()).as_deref(),
        Some("open sesame")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_outbox_retries_on_the_next_session_and_fails_visibly_in_the_end() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    alice.account.send_message(&bob.jid(), "warm up", SendOptions::default()).await.expect("sends");
    bob.wait_for_body(&alice.jid(), "warm up").await;

    // Written while the connection is gone: it waits, then goes out with the next session.
    alice.account.disconnect().await;
    let waiting = alice.account.send_message(&bob.jid(), "queued", SendOptions::default()).await.expect("stores");
    assert_eq!(waiting.send_state, Some(SendState::Pending));
    alice.account.connect().await.expect("reconnects");
    alice.wait_for_update("acked after reconnecting", waiting.id, |m| m.send_state == Some(SendState::Acked)).await;
    bob.wait_for_body(&alice.jid(), "queued").await;

    // An account whose outbox gives up at once: the message shows as failed, then retries.
    let quick = server.dir.path().join("clients").join("alice-quick");
    let mut quick =
        server.connect_with("alice", &quick, |config| config.timeouts.outbox_expiry = Duration::from_millis(1)).await;
    // A session with bob's devices first: encrypting needs no server after that.
    quick.account.send_message(&bob.jid(), "from the quick one", SendOptions::default()).await.expect("sends");
    bob.wait_for_body(&alice.jid(), "from the quick one").await;
    quick.account.disconnect().await;
    let doomed = quick.account.send_message(&bob.jid(), "too late", SendOptions::default()).await.expect("stores");
    quick.account.connect().await.expect("reconnects");
    quick.wait_for_update("failed", doomed.id, |m| m.send_state == Some(SendState::Failed)).await;
    let retried = quick.account.retry_message(doomed.id).await.expect("retries");
    assert_eq!(retried.send_state, Some(SendState::Pending));
    quick.wait_for_update("acked on retry", doomed.id, |m| m.send_state == Some(SendState::Acked)).await;
    bob.wait_for_body(&alice.jid(), "too late").await;
}

/// SRV answers the host app gives, as an OS resolver would.
struct FixedSrv {
    port: u16,
}

impl SrvResolver for FixedSrv {
    fn lookup_srv<'a>(&'a self, name: &'a str) -> BoxFuture<'a, io::Result<Vec<SrvRecord>>> {
        let records = if name.starts_with("_xmpps-client._tcp.") {
            vec![SrvRecord { target: "localhost.".into(), port: self.port, priority: 0, weight: 0 }]
        } else {
            Vec::new()
        };
        Box::pin(async move { Ok(records) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_injected_srv_resolver_finds_the_server() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let data = server.dir.path().join("clients").join("srv");
    let port = server.c2s_tls;
    let client = server
        .connect_with("alice", &data, |config| {
            config.server = None;
            config.srv_resolver = Some(Arc::new(FixedSrv { port }));
        })
        .await;
    assert!(client.account.connection_state().is_connected());
}

#[tokio::test(flavor = "multi_thread")]
async fn peer_features_come_from_disco_and_the_caps_cache() {
    let server = quark_or_skip!();
    let (mut alice, bob) = pair(&server).await;
    // Bob is online and subscribed both ways, so alice gets his presence and caps.
    let bob_jid = bob.jid();
    if alice.account.presence(&bob_jid).devices == 0 {
        alice
            .wait_for("bob's presence", |e| {
                matches!(e, XmppEvent::PresenceChanged { jid, presence } if *jid == bob_jid && presence.devices > 0)
                    .then_some(())
            })
            .await;
    }
    let features = alice.account.peer_features(&bob.jid()).await.expect("features");
    assert!(features.known);
    assert!(features.receipts && features.markers && features.corrections && features.reactions);
    assert!(features.retractions && features.replies && features.omemo);
    // Asked again: the same answer, now from the cache.
    assert_eq!(alice.account.peer_features(&bob.jid()).await.expect("features"), features);
    let unknown = alice.account.peer_features(&BareJid::new("nobody@quark.test").expect("jid")).await.expect("ok");
    assert!(!unknown.known);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_another_process_took_over_starts_afresh_on_resume() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let data = server.dir.path().join("clients").join("alice-phone");
    let mut app = server.connect_in("alice", &data).await;
    // Paused: the session waits on the server to be resumed.
    app.account.pause();
    // A notification extension on the same device (same folder, same resource) connects for a
    // moment, which ends the waiting session.
    let extension = server.connect_in("alice", &data).await;
    extension.account.disconnect().await;
    drop(extension);
    // Resuming fails (Quark's `<failed/>` carries no `h`), so the app starts a fresh session
    // once, rather than retrying the resumption without end.
    app.account.resume();
    app.wait_connected().await;
    let mut sessions = 0;
    let quiet = tokio::time::Instant::now() + Duration::from_secs(2);
    while let Ok(Ok(event)) = tokio::time::timeout_at(quiet, app.events.recv()).await {
        if matches!(event, XmppEvent::ConnectionChanged(xenia_xmpp::ConnectionState::Connected)) {
            sessions += 1;
        }
    }
    assert!(sessions <= 1, "reconnected {sessions} more times");
    assert!(app.account.connection_state().is_connected());
    app.account.ping().await.expect("the fresh session works");
}

#[tokio::test(flavor = "multi_thread")]
async fn marks_follow_the_account_to_its_other_devices() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let phone = server.connect_device("alice", "alice-phone").await;
    let mut laptop = server.connect_device("alice", "alice-laptop").await;
    let bob = Jid::new(&format!("bob@{}", common::DOMAIN)).expect("jid");
    let team = Jid::new(&format!("team@rooms.{}", common::DOMAIN)).expect("jid");
    let pinned =
        ConversationMark { conversation: bob.clone(), pinned: true, pin_order: Some(0.5), marked_unread: false };
    phone.account.set_conversation_mark(pinned.clone()).await.expect("pins");
    laptop.wait_for("the pin", |e| matches!(e, XmppEvent::MarksChanged).then_some(())).await;
    assert_eq!(laptop.account.conversation_marks().await.expect("marks"), vec![pinned.clone()]);

    // Changed while the laptop is away: it catches up when it connects.
    let laptop_dir = server.dir.path().join("clients").join("alice-laptop");
    laptop.account.disconnect().await;
    drop(laptop);
    let unread = ConversationMark { conversation: team.clone(), pinned: false, pin_order: None, marked_unread: true };
    phone.account.set_conversation_mark(unread.clone()).await.expect("marks unread");
    let unpinned = ConversationMark { pinned: false, pin_order: None, ..pinned };
    phone.account.set_conversation_mark(unpinned).await.expect("unpins");
    let mut laptop = server.connect_in("alice", &laptop_dir).await;
    laptop.wait_for("marks synced", |e| matches!(e, XmppEvent::MarksChanged).then_some(())).await;
    assert_eq!(laptop.account.conversation_marks().await.expect("marks"), vec![unread]);

    // Changed on the laptop while offline: sent after its next connect.
    laptop.account.disconnect().await;
    let read = ConversationMark { conversation: team, pinned: true, pin_order: None, marked_unread: false };
    laptop.account.set_conversation_mark(read.clone()).await.expect("saved offline");
    drop(laptop);
    let mut laptop = server.connect_in("alice", &laptop_dir).await;
    laptop.wait_for("marks synced", |e| matches!(e, XmppEvent::MarksChanged).then_some(())).await;
    assert_eq!(laptop.account.conversation_marks().await.expect("marks"), vec![read.clone()]);
    let mut tablet = server.connect_device("alice", "alice-tablet").await;
    tablet.wait_for("marks synced", |e| matches!(e, XmppEvent::MarksChanged).then_some(())).await;
    assert_eq!(tablet.account.conversation_marks().await.expect("marks"), vec![read]);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_the_avatar_reaches_contacts() {
    let server = quark_or_skip!();
    let (alice, mut bob) = pair(&server).await;
    alice.account.set_avatar(b"a small picture", "image/png").await.expect("sets");
    let alice_jid = alice.jid();
    bob.wait_for("the avatar", |e| matches!(e, XmppEvent::AvatarChanged { jid } if *jid == alice_jid).then_some(()))
        .await;
    let deadline = tokio::time::Instant::now() + common::WAIT;
    while bob.account.avatar(&alice_jid).await.expect("reads").is_none() {
        assert!(tokio::time::Instant::now() < deadline, "bob never got the avatar");
        let _ = tokio::time::timeout(std::time::Duration::from_millis(300), bob.events.recv()).await;
    }

    alice.account.remove_avatar().await.expect("removes");
    assert!(alice.account.avatar(&alice_jid).await.expect("reads").is_none());
    let deadline = tokio::time::Instant::now() + common::WAIT;
    while bob.account.avatar(&alice_jid).await.expect("reads").is_some() {
        assert!(tokio::time::Instant::now() < deadline, "bob still shows the avatar");
        let _ = tokio::time::timeout(std::time::Duration::from_millis(300), bob.events.recv()).await;
    }
    let contact = bob.account.contact(&alice_jid).await.expect("roster").expect("contact");
    assert_eq!(contact.avatar_hash, None);
    drop(alice);
}
