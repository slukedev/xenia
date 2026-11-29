//! One-to-one messaging against a real Quark server.

mod common;

use common::{Client, TestServer};
use xenia_xmpp::{ArchiveSearch, BareJid, ChatState, SendOptions, SendState, XmppEvent};

async fn pair(server: &TestServer) -> (Client, Client) {
    server.create_user("alice").await;
    server.create_user("bob").await;
    let mut alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    common::befriend(&mut alice, &mut bob).await;
    (alice, bob)
}

async fn bodies(client: &Client, conversation: &BareJid) -> Vec<String> {
    let page = client.account.messages(conversation, None, 100).await.expect("page");
    page.messages.into_iter().filter_map(|m| m.body).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn two_accounts_chat_both_ways() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;

    let sent = alice.account.send_message(&bob.jid(), "hi bob", SendOptions::default()).await.expect("sends");
    assert_eq!(sent.send_state, Some(SendState::Pending));
    let received = bob.wait_for_body(&alice.jid(), "hi bob").await;
    assert!(!received.is_outgoing);
    assert!(received.stanza_id.is_some(), "the server's stanza-id is kept for dedupe");
    alice.wait_for_update("server ack", sent.id, |m| m.send_state == Some(SendState::Acked)).await;
    alice.wait_for_update("delivery receipt", sent.id, |m| m.delivered).await;

    bob.account.send_message(&alice.jid(), "hi alice", SendOptions::default()).await.expect("sends");
    alice.wait_for_body(&bob.jid(), "hi alice").await;
    assert_eq!(bodies(&alice, &bob.jid()).await, vec!["hi bob", "hi alice"]);
    let conversations = alice.account.conversations(0, 10).await.expect("list");
    assert_eq!(conversations.len(), 1);
    assert_eq!(conversations[0].unread_count, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_device_gets_carbons_of_both_directions() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    let mut laptop = server.connect_device("alice", "alice-laptop").await;

    alice.account.send_message(&bob.jid(), "from my phone", SendOptions::default()).await.expect("sends");
    let copy = laptop.wait_for_body(&bob.jid(), "from my phone").await;
    assert!(copy.is_outgoing, "a sent carbon is our own message");
    bob.wait_for_body(&alice.jid(), "from my phone").await;

    bob.account.send_message(&alice.jid(), "to both", SendOptions::default()).await.expect("sends");
    laptop.wait_for_body(&bob.jid(), "to both").await;
    alice.wait_for_body(&bob.jid(), "to both").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_sent_while_offline_arrive_once_after_reconnecting() {
    let server = quark_or_skip!();
    let (alice, bob) = pair(&server).await;
    let bob_jid = bob.jid();
    bob.account.disconnect().await;
    drop(bob);

    for i in 0..3 {
        alice.account.send_message(&bob_jid, &format!("while away {i}"), SendOptions::default()).await.expect("sends");
    }
    // The same data folder: the archive cursor says where to pick up.
    let mut bob = server.connect("bob").await;
    let expected: Vec<String> = (0..3).map(|i| format!("while away {i}")).collect();
    let deadline = tokio::time::Instant::now() + common::WAIT;
    loop {
        let have = bodies(&bob, &alice.jid()).await;
        if have.len() >= 3 {
            assert_eq!(have, expected, "each message once, in order");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "missing messages: {have:?}");
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), bob.events.recv()).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn corrections_retractions_reactions_and_replies() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;

    let sent = alice.account.send_message(&bob.jid(), "teh plan", SendOptions::default()).await.expect("sends");
    let theirs = bob.wait_for_body(&alice.jid(), "teh plan").await;

    alice.account.correct_message(sent.id, "the plan").await.expect("corrects");
    let corrected = bob.wait_for_update("correction", theirs.id, |m| m.body.as_deref() == Some("the plan")).await;
    assert!(corrected.is_edited);

    bob.account.react(theirs.id, &["👍".to_owned()]).await.expect("reacts");
    let reacted = alice.wait_for_update("reaction", sent.id, |m| !m.reactions.is_empty()).await;
    assert_eq!(reacted.reactions[0].emoji, "👍");
    assert!(!reacted.reactions[0].includes_me);

    let reply = bob
        .account
        .send_message(&alice.jid(), "sounds good", SendOptions { reply_to: Some(theirs.id), ..Default::default() })
        .await
        .expect("replies");
    assert!(reply.reply_to.is_some());
    let got = alice.wait_for_body(&bob.jid(), "sounds good").await;
    assert_eq!(
        got.reply_to.and_then(|r| r.message),
        Some(sent.id),
        "the quote fallback is stripped and the reply resolved"
    );

    alice.account.retract_message(sent.id).await.expect("retracts");
    let gone = bob.wait_for_update("retraction", theirs.id, |m| m.retraction.is_some()).await;
    assert!(gone.body.is_none());
    assert!(gone.reactions.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn read_markers_and_typing() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;

    alice.account.send_chat_state(&bob.jid(), ChatState::Composing);
    let alice_jid = alice.jid();
    let state = bob
        .wait_for("typing", |e| match e {
            XmppEvent::Typing { conversation, state, .. } if *conversation == alice_jid => Some(*state),
            _ => None,
        })
        .await;
    assert_eq!(state, ChatState::Composing);

    let sent =
        alice.account.send_message(&bob.jid(), "did you read this?", SendOptions::default()).await.expect("sends");
    bob.wait_for_body(&alice.jid(), "did you read this?").await;
    assert_eq!(bob.account.conversation(&alice.jid()).await.expect("ok").expect("exists").unread_count, 1);
    bob.account.mark_read(&alice.jid()).await.expect("marks read");
    assert_eq!(bob.account.conversation(&alice.jid()).await.expect("ok").expect("exists").unread_count, 0);
    alice.wait_for_update("read marker", sent.id, |m| m.displayed).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_connection_resumes_without_losing_messages() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;

    alice.account.simulate_connection_loss();
    // Sent while alice's connection is down: the server holds them for the resumed session.
    for i in 0..3 {
        bob.account
            .send_message(&alice.jid(), &format!("during the outage {i}"), SendOptions::default())
            .await
            .expect("sends");
    }
    let queued =
        alice.account.send_message(&bob.jid(), "queued while down", SendOptions::default()).await.expect("queues");
    alice.wait_connected().await;
    for i in 0..3 {
        alice.wait_for_body(&bob.jid(), &format!("during the outage {i}")).await;
    }
    bob.wait_for_body(&alice.jid(), "queued while down").await;
    alice.wait_for_update("ack after resume", queued.id, |m| m.send_state == Some(SendState::Acked)).await;
    let have = bodies(&bob, &alice.jid()).await;
    assert_eq!(have.iter().filter(|b| *b == "queued while down").count(), 1, "sent exactly once");
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_tls_connects() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let data = server.dir.path().join("direct");
    let mut config = server.config("alice", &data);
    config.server = Some(xenia_xmpp::ServerAddress {
        host: "127.0.0.1".into(),
        port: server.c2s_tls,
        transport: xenia_xmpp::Transport::DirectTls,
    });
    let account = xenia_xmpp::XmppAccount::open(config).await.expect("opens");
    account.set_password(common::PASSWORD).expect("password");
    account.connect().await.expect("connects over direct TLS");
    account.ping().await.expect("pings");
}

#[tokio::test(flavor = "multi_thread")]
async fn pausing_and_resuming_keeps_the_session() {
    let server = quark_or_skip!();
    let (mut alice, bob) = pair(&server).await;

    alice.account.pause().await;
    assert_eq!(alice.account.connection_state(), xenia_xmpp::ConnectionState::Paused);
    bob.account.send_message(&alice.jid(), "while paused", SendOptions::default()).await.expect("sends");
    alice.account.resume();
    alice.wait_connected().await;
    alice.wait_for_body(&bob.jid(), "while paused").await;

    // A network change on a working connection keeps it.
    alice.account.network_changed();
    alice.account.ping().await.expect("still online");
    bob.account.send_message(&alice.jid(), "after the switch", SendOptions::default()).await.expect("sends");
    alice.wait_for_body(&bob.jid(), "after the switch").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn receipts_and_markers_stay_home_when_turned_off() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    alice.account.set_send_receipts(false);
    let quiet = bob.account.send_message(&alice.jid(), "one", SendOptions::default()).await.expect("sends");
    alice.wait_for_body(&bob.jid(), "one").await;
    alice.account.mark_read(&bob.jid()).await.expect("reads");
    let conversation = alice.account.conversation(&bob.jid()).await.expect("ok").expect("exists");
    assert_eq!(conversation.unread_count, 0, "read here all the same");

    // Turned on again, the next message is confirmed: anything for the first would have come
    // before it.
    alice.account.set_send_receipts(true);
    let loud = bob.account.send_message(&alice.jid(), "two", SendOptions::default()).await.expect("sends");
    alice.wait_for_body(&bob.jid(), "two").await;
    bob.wait_for_update("delivery receipt", loud.id, |m| m.delivered).await;
    let first = bob.account.message(quiet.id).await.expect("ok").expect("stored");
    assert!(!first.delivered && !first.displayed, "{first:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_receipts_off_what_one_device_reads_is_read_on_the_others() {
    let server = quark_or_skip!();
    let (mut phone, mut bob) = pair(&server).await;
    let mut laptop = server.connect_device("alice", "alice-laptop").await;
    phone.account.set_send_receipts(false);
    laptop.account.set_send_receipts(false);
    let (alice, bob_jid) = (phone.jid(), bob.jid());
    let mut sent = Vec::new();
    for body in ["one", "two"] {
        sent.push(bob.account.send_message(&alice, body, SendOptions::default()).await.expect("sends"));
        phone.wait_for_body(&bob_jid, body).await;
        laptop.wait_for_body(&bob_jid, body).await;
    }
    let before = laptop.account.conversation(&bob_jid).await.expect("ok").expect("exists");
    assert_eq!(before.unread_count, 2);

    // Read on the phone: the laptop follows as it happens.
    phone.account.mark_read(&bob_jid).await.expect("reads");
    laptop.wait_until_read(&bob_jid, "read on the phone").await;
    let (_, by) = laptop.read_position(&bob_jid).await.expect("a read position");
    assert_eq!(by, alice.to_string(), "a stanza-id from my own archive");

    // Read on the laptop while the phone is away: what the phone catches up on arrives read.
    let phone_dir = server.dir.path().join("clients").join("alice");
    phone.account.disconnect().await;
    drop(phone);
    sent.push(bob.account.send_message(&alice, "three", SendOptions::default()).await.expect("sends"));
    let three = laptop.wait_for_body(&bob_jid, "three").await;
    laptop.account.mark_read(&bob_jid).await.expect("reads");
    laptop.wait_for_read_position(&bob_jid, three.stanza_id.as_deref().expect("a stanza-id")).await;
    let mut phone = server.connect_in("alice", &phone_dir).await;
    phone.account.set_send_receipts(false);
    let caught_up = phone.account.conversation(&bob_jid).await.expect("ok").expect("exists");
    assert_eq!(caught_up.unread_count, 0, "{caught_up:?}");
    assert!(bodies(&phone, &bob_jid).await.contains(&"three".to_owned()));

    // Read on the phone while it's offline: sent after its next connect.
    sent.push(bob.account.send_message(&alice, "four", SendOptions::default()).await.expect("sends"));
    phone.wait_for_body(&bob_jid, "four").await;
    laptop.wait_for_body(&bob_jid, "four").await;
    phone.account.disconnect().await;
    phone.account.mark_read(&bob_jid).await.expect("reads offline");
    assert_eq!(phone.account.conversation(&bob_jid).await.expect("ok").expect("exists").unread_count, 0);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(laptop.account.conversation(&bob_jid).await.expect("ok").expect("exists").unread_count, 1);
    drop(phone);
    let _phone = server.connect_in("alice", &phone_dir).await;
    laptop.wait_until_read(&bob_jid, "read offline on the phone").await;

    // Bob learned none of it. Receipts on again on the laptop, the next message is confirmed:
    // anything for the earlier ones would have come before it.
    laptop.account.set_send_receipts(true);
    let loud = bob.account.send_message(&alice, "five", SendOptions::default()).await.expect("sends");
    laptop.wait_for_body(&bob_jid, "five").await;
    bob.wait_for_update("delivery receipt", loud.id, |m| m.delivered).await;
    for quiet in &sent {
        let stored = bob.account.message(quiet.id).await.expect("ok").expect("stored");
        assert!(!stored.delivered && !stored.displayed, "{stored:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_archive_is_searched_by_words_on_the_server() {
    let server = quark_or_skip!();
    let (alice, mut bob) = pair(&server).await;
    assert!(alice.account.can_search_archive(), "Quark advertises urn:xmpp:fulltext:0");
    alice.account.set_encryption(&bob.jid(), false).await.expect("in the clear");
    alice.account.send_message(&bob.jid(), "pizza tonight?", SendOptions::default()).await.expect("sends");
    bob.wait_for_body(&alice.jid(), "pizza tonight?").await;
    bob.account.set_encryption(&alice.jid(), false).await.expect("in the clear");
    bob.account.send_message(&alice.jid(), "sushi instead", SendOptions::default()).await.expect("sends");
    bob.account.set_encryption(&alice.jid(), true).await.expect("encrypted again");
    bob.account.send_message(&alice.jid(), "pizza is secret", SendOptions::default()).await.expect("sends");
    bob.wait_for_message("the encrypted copy", &alice.jid(), |m| m.body.as_deref() == Some("pizza is secret")).await;

    let found = bob
        .account
        .search_archive(ArchiveSearch { words: "pizza", max: 50, ..ArchiveSearch::default() })
        .await
        .expect("searches");
    let bodies: Vec<&str> = found.hits.iter().map(|h| h.body.as_str()).collect();
    assert_eq!(bodies, ["pizza tonight?"], "only what the server can read: {found:?}");
    let hit = &found.hits[0];
    assert_eq!(hit.conversation, alice.jid());
    assert!(!hit.outgoing && !hit.archive_id.is_empty());
    let stored = bob.account.messages(&alice.jid(), None, 50).await.expect("page").messages;
    assert!(stored.iter().any(|m| m.stanza_id.as_deref() == Some(hit.archive_id.as_str())), "the same id");

    let elsewhere = server.jid("carol");
    let none = bob
        .account
        .search_archive(ArchiveSearch { words: "pizza", with: Some(&elsewhere), max: 50, ..ArchiveSearch::default() })
        .await
        .expect("searches");
    assert!(none.hits.is_empty());
    let sushi = bob
        .account
        .search_archive(ArchiveSearch { words: "sushi", with: Some(&alice.jid()), max: 50, ..ArchiveSearch::default() })
        .await
        .expect("searches");
    assert!(sushi.hits.len() == 1 && sushi.hits[0].outgoing);
}
