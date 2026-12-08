//! Accounts with more history and groups than one archive page or one join at a time covers,
//! against a real Quark server.

mod common;

use std::time::Duration;

use futures_util::future::join_all;
use xenia_xmpp::{BareJid, Bookmark, ConversationKind, RoomOptions, SendOptions, SendState, XmppError, XmppEvent};

fn room(name: &str) -> BareJid {
    BareJid::new(&format!("{name}@rooms.{}", common::DOMAIN)).expect("room")
}

/// Sends chat messages through the server's admin socket, a batch at a time; batches arrive
/// in the archive in order.
async fn send_all(server: &common::TestServer, to: &BareJid, messages: Vec<(String, String)>) {
    for chunk in messages.chunks(16) {
        join_all(chunk.iter().map(|(from, body)| {
            server.ctl(
                "message.send",
                serde_json::json!({ "from": format!("{from}@{}", common::DOMAIN), "to": to.to_string(), "body": body }),
            )
        }))
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_sign_in_lists_chats_older_than_the_newest_archive_page() {
    let server = quark_or_skip!();
    let contacts: Vec<String> = (0..60).map(|i| format!("friend{i:02}")).collect();
    for user in ["maya", "chatty", "oldfriend"].into_iter().map(str::to_owned).chain(contacts.iter().cloned()) {
        server.create_user(&user).await;
    }
    let maya = server.jid("maya");
    // Oldest first: one old friend, filler, one message from each of 60 friends, then more
    // than a page from one chatty contact.
    send_all(&server, &maya, vec![("oldfriend".into(), "long time".into())]).await;
    send_all(&server, &maya, (0..250).map(|i| ("chatty".to_owned(), format!("filler {i}"))).collect()).await;
    send_all(&server, &maya, contacts.iter().map(|c| (c.clone(), format!("hi from {c}"))).collect()).await;
    send_all(&server, &maya, (0..250).map(|i| ("chatty".to_owned(), format!("news {i}"))).collect()).await;

    // Another device takes the waiting messages and adds the old friend to the roster.
    let old = server.connect_device("maya", "maya-old").await;
    old.account.add_contact(&server.jid("oldfriend"), None).await.expect("adds");
    old.account.disconnect().await;
    drop(old);

    let new = server.connect_device("maya", "maya-new").await;
    let mut expected: Vec<BareJid> = contacts.iter().map(|c| server.jid(c)).collect();
    expected.push(server.jid("chatty"));
    expected.push(server.jid("oldfriend"));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let listed: Vec<BareJid> = new
            .account
            .conversations(0, 1000)
            .await
            .expect("lists")
            .into_iter()
            .filter(|c| c.kind == ConversationKind::Chat)
            .map(|c| c.jid.to_bare())
            .collect();
        let missing: Vec<&BareJid> = expected.iter().filter(|j| !listed.contains(j)).collect();
        if missing.is_empty() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "never listed: {missing:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let old_friend = new.account.messages(&server.jid("oldfriend"), None, 10).await.expect("page").messages;
    assert_eq!(old_friend.iter().filter_map(|m| m.body.as_deref()).collect::<Vec<_>>(), vec!["long time"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn bookmarked_rooms_are_joined_with_a_nickname_the_room_takes() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let bob = server.connect("bob").await;
    let (busy, long) = (room("busy"), room("long"));
    for room in [&busy, &long] {
        let options = RoomOptions { members_only: false, ..RoomOptions::default() };
        bob.account.create_room(room, "ally", options).await.expect("creates");
    }
    let too_long = "a".repeat(110);
    let alice = server.connect_device("alice", "alice-old").await;
    for (room, nick) in [(&busy, "ally"), (&long, too_long.as_str())] {
        let bookmark =
            Bookmark { room: room.clone(), name: None, nick: Some(nick.into()), autojoin: true, password: None };
        alice.account.set_bookmark(&bookmark).await.expect("saves");
    }
    alice.account.disconnect().await;
    drop(alice);

    let mut phone = server.connect_device("alice", "alice-phone").await;
    let mut joined = Vec::new();
    while joined.len() < 2 {
        let room = phone.wait_for("autojoin", |e| match e {
            XmppEvent::RoomJoined { room } => Some(room.clone()),
            XmppEvent::RoomLeft { room, error: Some(error) } => panic!("{room} wasn't joined: {error}"),
            _ => None,
        });
        joined.push(room.await);
    }
    let nick = |conversation: Option<xenia_xmpp::Conversation>| conversation.expect("listed").nick.expect("a nick");
    // Taken by bob: the account's own name instead.
    assert_eq!(nick(phone.account.conversation(&busy).await.expect("reads")), "alice");
    // Longer than the room allows: a shorter one.
    let short = nick(phone.account.conversation(&long).await.expect("reads"));
    assert!(too_long.starts_with(&short) && short.len() < 100, "{short}");
    assert!(phone.account.occupants(&long).iter().any(|o| o.nick == short));
    assert_eq!(phone.account.room_join_error(&busy), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bookmarked_room_that_cant_be_joined_stays_listed_with_why() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let bob = server.connect("bob").await;
    let private = room("private");
    bob.account.create_room(&private, "bob", RoomOptions::default()).await.expect("creates members-only");
    let gone = room("gone");
    let alice = server.connect_device("alice", "alice-old").await;
    for room in [&private, &gone] {
        let bookmark = Bookmark {
            room: room.clone(),
            name: Some(format!("Saved {}", room.node().expect("node"))),
            nick: None,
            autojoin: true,
            password: None,
        };
        alice.account.set_bookmark(&bookmark).await.expect("saves");
    }
    alice.account.disconnect().await;
    drop(alice);

    let mut phone = server.connect_device("alice", "alice-phone").await;
    let mut refused = Vec::new();
    while refused.len() < 2 {
        let failed = phone.wait_for("a refused join", |e| match e {
            XmppEvent::RoomLeft { room, error: Some(error) } => Some((room.clone(), error.clone())),
            _ => None,
        });
        refused.push(failed.await);
    }
    for room in [&private, &gone] {
        let conversation = phone.account.conversation(room).await.expect("reads").expect("still listed");
        assert_eq!(conversation.kind, ConversationKind::Group);
        assert_eq!(conversation.name.as_deref(), Some(format!("Saved {}", room.node().expect("node")).as_str()));
        assert!(phone.account.room_join_error(room).is_some(), "{room} has no error");
    }
    assert!(matches!(phone.account.room_join_error(&private), Some(XmppError::Forbidden { .. })));
    assert_eq!(phone.account.room_join_error(&gone), Some(XmppError::NotFound));
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_a_room_refuses_for_speed_are_sent_again_once() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let alice = server.connect("alice").await;
    let bob = server.connect("bob").await;
    let team = room("fast");
    let options = RoomOptions { members_only: false, ..RoomOptions::default() };
    alice.account.create_room(&team, "alice", options).await.expect("creates");
    bob.account.join_room(&team, "bob", None).await.expect("joins");
    // More than the room lets one person send at once (Quark: 20, then 4 a second).
    let bodies: Vec<String> = (0..40).map(|i| format!("burst {i}")).collect();
    for body in &bodies {
        alice.account.send_message(&team, body, SendOptions::default()).await.expect("queues");
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    loop {
        let seen: Vec<String> = bob
            .account
            .messages(&team, None, 100)
            .await
            .expect("page")
            .messages
            .into_iter()
            .filter_map(|m| m.body)
            .collect();
        if bodies.iter().all(|b| seen.contains(b)) {
            for body in &bodies {
                assert_eq!(seen.iter().filter(|s| *s == body).count(), 1, "{body} arrived more than once");
            }
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "only {} of 40 arrived", seen.len());
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let mine = alice.account.messages(&team, None, 100).await.expect("page").messages;
    assert!(mine.iter().all(|m| m.send_state != Some(SendState::Failed)), "a message stayed failed");
}
