//! Group chats, bookmarks, files and push against a real Quark server.

mod common;

use minidom::Element;
use xenia_xmpp::{BareJid, Bookmark, RoomOptions, SendOptions, XmppAccount, XmppEvent};

fn room(name: &str) -> BareJid {
    BareJid::new(&format!("{name}@rooms.{}", common::DOMAIN)).expect("room")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_room_is_created_joined_and_keeps_history() {
    let server = quark_or_skip!();
    for user in ["alice", "bob", "carol"] {
        server.create_user(user).await;
    }
    let mut alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    let team = room("team");

    let options = RoomOptions { name: Some("Team".into()), members_only: false, ..RoomOptions::default() };
    assert!(alice.account.create_room(&team, "alice", options).await.expect("creates"), "status 201");
    bob.account.join_room(&team, "bob", None).await.expect("joins");
    let account = alice.account.clone();
    let bob_is_in = alice
        .wait_for("bob in the room", |e| {
            matches!(e, XmppEvent::OccupantsChanged { room } if *room == team)
                .then(|| account.occupants(&team))
                .filter(|o| o.iter().any(|o| o.nick == "bob"))
        })
        .await;
    assert!(bob_is_in.iter().all(|o| o.occupant_id.is_some()), "{bob_is_in:?}");

    alice.account.send_message(&team, "welcome", SendOptions::default()).await.expect("sends");
    let at_bob = bob.wait_for_body(&team, "welcome").await;
    assert!(at_bob.stanza_id.is_some() && at_bob.sender.occupant_id.is_some());
    assert_eq!(at_bob.sender.nick.as_deref(), Some("alice"));
    bob.account.send_message(&team, "thanks", SendOptions::default()).await.expect("sends");
    let own_echo = alice.wait_for_body(&team, "thanks").await;
    assert!(!own_echo.is_outgoing);
    let mine = alice.account.messages(&team, None, 10).await.expect("page").messages;
    assert_eq!(
        mine.iter().filter(|m| m.body.as_deref() == Some("welcome")).count(),
        1,
        "the echo merged into the sent message"
    );

    // A late joiner gets the history from the room's archive.
    let mut carol = server.connect("carol").await;
    carol.account.join_room(&team, "carol", None).await.expect("joins");
    carol
        .wait_for("room history", |e| {
            matches!(e, XmppEvent::HistorySynced { archive } if *archive == team).then_some(())
        })
        .await;
    let history: Vec<String> = carol
        .account
        .messages(&team, None, 10)
        .await
        .expect("page")
        .messages
        .into_iter()
        .filter_map(|m| m.body)
        .collect();
    assert_eq!(history, vec!["welcome", "thanks"]);
    let conversation = carol.account.conversation(&team).await.expect("ok").expect("exists");
    assert_eq!(conversation.name.as_deref(), Some("Team"));
    assert!(conversation.joined);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_room_read_on_one_device_is_read_on_the_others() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let bob = server.connect("bob").await;
    let mut phone = server.connect_device("alice", "alice-phone").await;
    let mut laptop = server.connect_device("alice", "alice-laptop").await;
    phone.account.set_send_receipts(false);
    laptop.account.set_send_receipts(false);
    let team = room("team");
    let options = RoomOptions { members_only: false, ..RoomOptions::default() };
    bob.account.create_room(&team, "bob", options).await.expect("creates");
    phone.account.join_room(&team, "alice", None).await.expect("joins");
    laptop.account.join_room(&team, "alice-laptop", None).await.expect("joins");

    bob.account.send_message(&team, "hello room", SendOptions::default()).await.expect("sends");
    let at_laptop = laptop.wait_for_body(&team, "hello room").await;
    phone.wait_for_body(&team, "hello room").await;
    assert_eq!(laptop.account.conversation(&team).await.expect("ok").expect("exists").unread_count, 1);
    phone.account.mark_read(&team).await.expect("reads");
    laptop.wait_until_read(&team, "read on the phone").await;
    let (id, by) = laptop.read_position(&team).await.expect("a read position");
    assert_eq!(Some(id), at_laptop.stanza_id, "the room's stanza-id");
    assert_eq!(by, team.to_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn moderators_remove_messages_and_impostors_cannot_retract() {
    let server = quark_or_skip!();
    for user in ["alice", "bob", "mallory"] {
        server.create_user(user).await;
    }
    let alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    let mallory = server.connect("mallory").await;
    let team = room("mods");
    alice
        .account
        .create_room(&team, "alice", RoomOptions { members_only: false, ..Default::default() })
        .await
        .expect("creates");
    bob.account.join_room(&team, "bob", None).await.expect("joins");
    mallory.account.join_room(&team, "mallory", None).await.expect("joins");

    alice.account.send_message(&team, "keep me", SendOptions::default()).await.expect("sends");
    let keep = bob.wait_for_body(&team, "keep me").await;
    let stanza_id = keep.stanza_id.clone().expect("stanza id");
    let forged: Element = format!(
        "<message xmlns='jabber:client' type='groupchat' to='{team}' id='f'>\
         <retract xmlns='urn:xmpp:message-retract:1' id='{stanza_id}'/><body>x</body></message>"
    )
    .parse()
    .expect("xml");
    mallory.account.send_raw_for_tests(forged).await.expect("sends");
    mallory.account.send_message(&team, "spam", SendOptions::default()).await.expect("sends");
    let spam = bob.wait_for_body(&team, "spam").await;
    let kept = bob.account.message(keep.id).await.expect("ok").expect("exists");
    assert!(kept.retraction.is_none(), "only the author or a moderator may remove it");

    // Alice owns the room, so she moderates; she refers to the message by the room's id.
    let at_alice = alice.account.messages(&team, None, 10).await.expect("page");
    let spam_at_alice = at_alice.messages.iter().find(|m| m.body.as_deref() == Some("spam"));
    let spam_at_alice = match spam_at_alice {
        Some(m) => m.clone(),
        None => {
            let mut alice = alice;
            let m = alice.wait_for_body(&team, "spam").await;
            alice.account.moderate(m.id, Some("spam")).await.expect("moderates");
            let removed = bob.wait_for_update("moderation", spam.id, |m| m.retraction.is_some()).await;
            assert!(removed.retraction.expect("retracted").by_moderator);
            return;
        }
    };
    alice.account.moderate(spam_at_alice.id, Some("spam")).await.expect("moderates");
    let removed = bob.wait_for_update("moderation", spam.id, |m| m.retraction.is_some()).await;
    assert!(removed.retraction.expect("retracted").by_moderator);
}

#[tokio::test(flavor = "multi_thread")]
async fn invitations_reach_the_invitee() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    let team = room("party");
    alice.account.create_room(&team, "alice", RoomOptions::default()).await.expect("creates");
    alice.account.invite_to_room(&team, &bob.jid(), Some("come"), true).await.expect("invites");
    let (invited_to, reason) = bob
        .wait_for("invite", |e| match e {
            XmppEvent::RoomInvite { room, reason, .. } => Some((room.clone(), reason.clone())),
            _ => None,
        })
        .await;
    assert_eq!(invited_to, team);
    assert_eq!(reason.as_deref(), Some("come"));
    // The mediated invitation made bob a member of the members-only room.
    bob.account.join_room(&team, "bob", None).await.expect("joins");
}

#[tokio::test(flavor = "multi_thread")]
async fn invitations_wait_across_a_restart_until_answered() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    let first = room("first");
    let second = room("second");
    alice.account.create_room(&first, "alice", RoomOptions::default()).await.expect("creates");
    alice.account.invite_to_room(&first, &bob.jid(), Some("come"), true).await.expect("invites");
    bob.wait_for("invite", |e| matches!(e, XmppEvent::RoomInvite { room, .. } if *room == first).then_some(())).await;
    bob.account.disconnect().await;
    drop(bob);
    // The second comes while bob is away: it reaches him through his archive.
    alice.account.create_room(&second, "alice", RoomOptions::default()).await.expect("creates");
    alice.account.invite_to_room(&second, &server.jid("bob"), Some("come"), true).await.expect("invites");

    // The same device after a restart has both, with who sent them, and no messages for them.
    let bob = server.connect("bob").await;
    assert!(bob.account.conversation(&second).await.expect("ok").is_none(), "an invitation, not a chat");
    let waiting = bob.account.room_invitations().await.expect("invitations");
    let rooms: Vec<&BareJid> = waiting.iter().map(|i| &i.room).collect();
    assert_eq!(waiting.len(), 2, "{waiting:?}");
    assert!(rooms.contains(&&first) && rooms.contains(&&second));
    assert!(waiting.iter().all(|i| i.from == alice.jid() && i.reason.as_deref() == Some("come")));

    assert!(bob.account.decline_room_invitation(&first).await.expect("declines"));
    bob.account.accept_room_invitation(&second, "bob").await.expect("accepts");
    assert!(bob.account.room_invitations().await.expect("invitations").is_empty());
    assert!(bob.account.conversation(&second).await.expect("ok").is_some_and(|c| c.joined));
    let declined = bob.account.conversation(&first).await.expect("ok");
    assert!(declined.as_ref().is_none_or(|c| !c.joined), "declined: never joined: {declined:?}");

    // Answered stays answered: the archive's copies don't bring them back.
    bob.account.disconnect().await;
    drop(bob);
    let bob = server.connect("bob").await;
    assert!(bob.account.room_invitations().await.expect("invitations").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_rename_a_room_for_everyone() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    let team = room("renamed");
    let options = RoomOptions { name: Some("Old".into()), members_only: false, ..RoomOptions::default() };
    alice.account.create_room(&team, "alice", options).await.expect("creates");
    bob.account.join_room(&team, "bob", None).await.expect("joins");
    assert!(alice.account.is_room_owner(&team));
    assert!(!bob.account.is_room_owner(&team));
    assert!(bob.account.rename_room(&team, "Mine").await.is_err(), "only owners configure a room");

    alice.account.rename_room(&team, "New").await.expect("renames");
    assert_eq!(alice.account.conversation(&team).await.expect("ok").and_then(|c| c.name).as_deref(), Some("New"));
    let deadline = tokio::time::Instant::now() + common::WAIT;
    loop {
        let name = bob.account.conversation(&team).await.expect("ok").and_then(|c| c.name);
        if name.as_deref() == Some("New") {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "bob never saw the new name: {name:?}");
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), bob.events.recv()).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bookmarks_survive_a_restart_and_autojoin() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let alice = server.connect("alice").await;
    let team = room("saved");
    alice.account.create_room(&team, "alice", RoomOptions::default()).await.expect("creates");
    let bookmark = Bookmark {
        room: team.clone(),
        name: Some("Saved".into()),
        nick: Some("ally".into()),
        autojoin: true,
        password: None,
    };
    alice.account.set_bookmark(&bookmark).await.expect("saves");
    // Updating it again exercises the node's existing configuration.
    alice.account.set_bookmark(&bookmark).await.expect("saves again");
    alice.account.disconnect().await;
    drop(alice);

    // A new device starts with an empty database.
    let mut phone = server.connect_device("alice", "alice-new-phone").await;
    phone.wait_for("autojoin", |e| matches!(e, XmppEvent::RoomJoined { room } if *room == team).then_some(())).await;
    assert_eq!(phone.account.bookmarks().await.expect("list"), vec![bookmark]);
    assert!(phone.account.occupants(&team).iter().any(|o| o.nick == "ally"));
    phone.account.remove_bookmark(&team).await.expect("removes");
    assert!(phone.account.bookmarks().await.expect("list").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn files_upload_and_download() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    assert!(alice.account.server_info().upload_service.is_some());
    // In the clear: the encrypted kind has its own test with OMEMO.
    alice.account.set_encryption(&bob.jid(), false).await.expect("turns encryption off");
    let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let path = server.dir.path().join("photo.jpg");
    std::fs::write(&path, &bytes).expect("writes");

    alice
        .account
        .send_file(&bob.jid(), &path, "../photo\u{202e}gpj.jpg", "image/jpeg")
        .await
        .expect("uploads and sends");
    let alice_jid = alice.jid();
    let received = bob
        .wait_for("file message", |e| match e {
            XmppEvent::MessagesAdded { conversation, messages } if *conversation == alice_jid => {
                messages.iter().find(|m| m.attachment.is_some()).cloned()
            }
            _ => None,
        })
        .await;
    let attachment = received.attachment.expect("attachment");
    assert!(attachment.url.starts_with("https://"));
    assert!(received.body.is_none(), "the URL body is the attachment, not text");
    assert!(!received.encrypted);
    // File metadata (XEP-0446 in XEP-0447) says what the file is before it's downloaded.
    assert_eq!(attachment.name.as_deref(), Some("photogpj.jpg"));
    assert_eq!(attachment.mime.as_deref(), Some("image/jpeg"));
    assert_eq!(attachment.size, Some(bytes.len() as u64));

    let target = server.dir.path().join("downloaded.jpg");
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    let progress = move |p: xenia_xmpp::TransferProgress| record.lock().expect("lock").push(p.bytes);
    let size = bob.account.download_to(&attachment.url, &target, 1 << 20, Some(&progress)).await.expect("downloads");
    assert_eq!(size, bytes.len() as u64);
    assert_eq!(std::fs::read(&target).expect("reads"), bytes);
    let seen = seen.lock().expect("lock").clone();
    assert_eq!(seen.last().copied(), Some(bytes.len() as u64), "progress ends at the size");
    assert!(seen.windows(2).all(|w| w[0] < w[1]), "progress only grows");

    let capped = server.dir.path().join("capped.jpg");
    assert!(matches!(
        bob.account.download_to(&attachment.url, &capped, 1000, None).await,
        Err(xenia_xmpp::XmppError::TooLarge { .. })
    ));
    assert!(!capped.exists(), "nothing is left behind");
    let plain_http = attachment.url.replacen("https://", "http://", 1);
    assert!(matches!(
        bob.account.download_to(&plain_http, &capped, 1 << 20, None).await,
        Err(xenia_xmpp::XmppError::InvalidInput { .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn push_can_be_enabled_and_disabled() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let alice = server.connect("alice").await;
    let app_server = BareJid::new("push.example.org").expect("jid");
    alice.account.enable_push(&app_server, "device-token-node", Some("s3cret")).await.expect("enables");
    alice.account.disable_push(&app_server, Some("device-token-node")).await.expect("disables");
}

#[tokio::test(flavor = "multi_thread")]
async fn profile_nickname_and_avatar() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let mut alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    common::befriend(&mut alice, &mut bob).await;
    alice.account.set_nickname("Alice A.").await.expect("publishes nick");
    assert_eq!(bob.account.fetch_nickname(&alice.jid()).await.expect("fetches").as_deref(), Some("Alice A."));
    let png = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    alice.account.set_avatar(&png, "image/png").await.expect("publishes avatar");
    let alice_jid = alice.jid();
    bob.wait_for("avatar", |e| matches!(e, XmppEvent::AvatarChanged { jid } if *jid == alice_jid).then_some(())).await;
    let avatar = bob.account.avatar(&alice.jid()).await.expect("ok").expect("cached");
    assert_eq!(avatar.bytes, png);
    let _ = XmppAccount::jid;
}
