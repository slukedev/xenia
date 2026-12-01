//! OMEMO end to end against a real Quark server: devices publishing and finding each other,
//! carbons and second devices, archives, trust, encrypted files and private rooms.

mod common;

use common::{Client, TestServer};
use xenia_xmpp::{
    BareJid, DeviceTrust, EncryptionError, EncryptionState, Jid, OmemoVersion, RoomOptions, SendOptions, XmppError,
    XmppEvent,
};

async fn pair(server: &TestServer) -> (Client, Client) {
    server.create_user("alice").await;
    server.create_user("bob").await;
    let mut alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    common::befriend(&mut alice, &mut bob).await;
    (alice, bob)
}

/// A pair whose devices only speak OMEMO 0.3.
async fn pair_on_0_3(server: &TestServer) -> (Client, Client) {
    server.create_user("alice").await;
    server.create_user("bob").await;
    let only_0_3 = |config: &mut xenia_xmpp::AccountConfig| config.omemo2 = false;
    let mut alice = server.connect_with("alice", &server.dir.path().join("alice-0.3"), only_0_3).await;
    let mut bob = server.connect_with("bob", &server.dir.path().join("bob-0.3"), only_0_3).await;
    common::befriend(&mut alice, &mut bob).await;
    (alice, bob)
}

fn room(name: &str) -> BareJid {
    BareJid::new(&format!("{name}@rooms.{}", common::DOMAIN)).expect("room")
}

/// The device ids `who` sees for `jid`, fresh from the server.
async fn devices(who: &Client, jid: &BareJid) -> Vec<u32> {
    who.account
        .omemo_devices(jid)
        .await
        .expect("devices")
        .into_iter()
        .filter(|d| d.active)
        .map(|d| d.device_id)
        .collect()
}

/// Waits for a message with this text that arrived encrypted and readable.
async fn wait_encrypted(client: &mut Client, conversation: &BareJid, body: &str) -> xenia_xmpp::Message {
    let message = client.wait_for_body(conversation, body).await;
    assert!(message.encrypted, "{body:?} arrived in the clear");
    let encryption = message.encryption.expect("encryption details");
    assert!(!encryption.failed, "{body:?} didn't decrypt");
    message
}

#[tokio::test(flavor = "multi_thread")]
async fn encrypted_chat_reaches_every_device_both_ways() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    let mut laptop = server.connect_device("alice", "alice-laptop").await;
    let mut tablet = server.connect_device("bob", "bob-tablet").await;
    // Fresh lists, so nobody waits on a notification that is still on its way.
    assert_eq!(devices(&alice, &bob.jid()).await.len(), 2);
    assert_eq!(devices(&alice, &alice.jid()).await.len(), 1, "the laptop, not this device");
    assert_eq!(devices(&tablet, &alice.jid()).await.len(), 2);
    assert_eq!(devices(&tablet, &bob.jid()).await.len(), 1);

    assert_eq!(
        alice.account.encryption_state(&bob.jid()).await.expect("state"),
        EncryptionState::On { version: OmemoVersion::V2 },
        "every device has OMEMO 2"
    );
    let sent = alice.account.send_message(&bob.jid(), "the plan is on", SendOptions::default()).await.expect("sends");
    assert!(sent.encrypted);
    let at_bob = wait_encrypted(&mut bob, &alice.jid(), "the plan is on").await;
    let encryption = at_bob.encryption.expect("details");
    assert_eq!(encryption.sender_trust, Some(DeviceTrust::BlindlyTrusted));
    assert_eq!(encryption.sender_device, Some(alice.account.own_device_id()));
    wait_encrypted(&mut tablet, &alice.jid(), "the plan is on").await;
    let copy = wait_encrypted(&mut laptop, &bob.jid(), "the plan is on").await;
    assert!(copy.is_outgoing, "the laptop reads the sent carbon");

    tablet.account.send_message(&alice.jid(), "count me in", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "count me in").await;
    wait_encrypted(&mut laptop, &bob.jid(), "count me in").await;
    let own_copy = wait_encrypted(&mut bob, &alice.jid(), "count me in").await;
    assert!(own_copy.is_outgoing);

    // Corrections are encrypted too.
    alice.account.correct_message(sent.id, "the plan is off").await.expect("corrects");
    bob.wait_for_update("correction", at_bob.id, |m| m.body.as_deref() == Some("the plan is off")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_encrypted_message_waits_in_the_archive_and_decrypts_once() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    alice.account.send_message(&bob.jid(), "before", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "before").await;
    let bob_jid = bob.jid();
    bob.account.disconnect().await;
    drop(bob);

    for i in 0..3 {
        alice.account.send_message(&bob_jid, &format!("while away {i}"), SendOptions::default()).await.expect("sends");
    }
    let mut bob = server.connect("bob").await;
    let expected: Vec<String> = ["before", "while away 0", "while away 1", "while away 2"].map(String::from).to_vec();
    let deadline = tokio::time::Instant::now() + common::WAIT;
    loop {
        let page = bob.account.messages(&alice.jid(), None, 50).await.expect("page");
        if page.messages.len() >= expected.len() {
            let bodies: Vec<String> = page.messages.iter().filter_map(|m| m.body.clone()).collect();
            assert_eq!(bodies, expected, "each message once, readable");
            assert!(page.messages.iter().all(|m| m.encryption.is_some_and(|e| !e.failed)));
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "missing messages: {:?}", page.messages);
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), bob.events.recv()).await;
    }

    // Replaying the archive again (a second reconnect) changes nothing and breaks no session.
    bob.account.disconnect().await;
    drop(bob);
    let mut bob = server.connect("bob").await;
    let page = bob.account.messages(&alice.jid(), None, 50).await.expect("page");
    assert_eq!(page.messages.len(), expected.len());
    bob.account.send_message(&alice.jid(), "still readable", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "still readable").await;
    alice.account.send_message(&bob.jid(), "and back", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "and back").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_devices_are_trusted_blindly_until_one_is_verified() {
    let server = quark_or_skip!();
    let (alice, mut bob) = pair(&server).await;
    alice.account.send_message(&bob.jid(), "hi", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "hi").await;
    let phone = bob.account.own_device_id();

    // Blind trust: a new device of bob's just gets messages.
    let mut tablet = server.connect_device("bob", "bob-tablet").await;
    let tablet_id = tablet.account.own_device_id();
    assert!(devices(&alice, &bob.jid()).await.contains(&tablet_id));
    alice.account.send_message(&bob.jid(), "to both", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut tablet, &alice.jid(), "to both").await;
    let known = alice.account.omemo_devices(&bob.jid()).await.expect("devices");
    assert!(known.iter().all(|d| d.trust == Some(DeviceTrust::BlindlyTrusted)), "{known:?}");

    // Alice compares bob's phone's fingerprint and verifies it.
    let fingerprint = bob.account.own_fingerprint().await.expect("fingerprint");
    let wrong = tablet.account.own_fingerprint().await.expect("fingerprint");
    assert!(alice.account.verify_device(&bob.jid(), phone, &wrong).await.is_err(), "a wrong fingerprint is refused");
    alice.account.verify_device(&bob.jid(), phone, &fingerprint).await.expect("verifies");

    // From now on a new device needs alice's decision, and nothing goes out until then.
    let mut laptop = server.connect_device("bob", "bob-laptop").await;
    let laptop_id = laptop.account.own_device_id();
    assert!(devices(&alice, &bob.jid()).await.contains(&laptop_id));
    let refused = alice.account.send_message(&bob.jid(), "secret", SendOptions::default()).await;
    let Err(XmppError::Encryption(EncryptionError::UndecidedDevices { devices: undecided })) = refused else {
        panic!("expected undecided devices, got {refused:?}");
    };
    assert_eq!(undecided.len(), 1);
    assert_eq!(undecided[0].device_id, laptop_id);
    assert_eq!(undecided[0].fingerprint, laptop.account.own_fingerprint().await.expect("fingerprint"));
    let stored = alice.account.messages(&bob.jid(), None, 50).await.expect("page");
    assert!(stored.messages.iter().all(|m| m.body.as_deref() != Some("secret")), "nothing was stored or sent");
    let listed = alice.account.omemo_devices(&bob.jid()).await.expect("devices");
    assert!(listed.iter().any(|d| d.device_id == laptop_id && d.trust == Some(DeviceTrust::Undecided)));
    assert!(listed.iter().any(|d| d.device_id == phone && d.trust == Some(DeviceTrust::Verified)));

    alice.account.trust_device(&bob.jid(), laptop_id).await.expect("accepts");
    alice.account.send_message(&bob.jid(), "secret", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut laptop, &alice.jid(), "secret").await;
    wait_encrypted(&mut bob, &alice.jid(), "secret").await;

    // A rejected device gets nothing it can read.
    alice.account.distrust_device(&bob.jid(), tablet_id).await.expect("rejects");
    alice.account.send_message(&bob.jid(), "not for the tablet", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "not for the tablet").await;
    let unreadable = tablet
        .wait_for_message("an unreadable message", &alice.jid(), |m| m.encryption.is_some_and(|e| e.failed))
        .await;
    assert!(unreadable.body.is_none());
}

/// Base64 for test stanzas.
fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A well-formed OMEMO 0.3 Signal message whose MAC can't verify: what a session that drifted
/// apart produces.
fn undecryptable_signal_message() -> Vec<u8> {
    let mut message = vec![0x33];
    message.extend([0x0a, 33, 0x05]);
    message.extend((1..=32u8).map(|i| i.wrapping_mul(37)));
    message.extend([0x10, 7, 0x18, 0]);
    message.extend([0x22, 32]);
    message.extend([0xAB; 32]);
    message.extend([0x5A; 8]);
    message
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_session_is_repaired_with_a_key_transport_nobody_sees() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair_on_0_3(&server).await;
    alice.account.send_message(&bob.jid(), "hi", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "hi").await;
    bob.account.send_message(&alice.jid(), "hey", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "hey").await;
    while alice.events.try_recv().is_ok() {}

    // A message from alice's device that bob's session can't read.
    let stanza = format!(
        "<message xmlns='jabber:client' to='{bob}' type='chat' id='broken-1'>\
           <encrypted xmlns='eu.siacs.conversations.axolotl'><header sid='{sid}'>\
             <key rid='{rid}'>{key}</key><iv>{iv}</iv></header><payload>{payload}</payload></encrypted>\
           <body>encrypted</body><store xmlns='urn:xmpp:hints'/></message>",
        bob = bob.jid(),
        sid = alice.account.own_device_id(),
        rid = bob.account.own_device_id(),
        key = base64(&undecryptable_signal_message()),
        iv = base64(&[1; 12]),
        payload = base64(&[2; 24]),
    );
    alice.account.send_raw_for_tests(stanza.parse().expect("stanza")).await.expect("sends");
    let unreadable =
        bob.wait_for_message("the broken message", &alice.jid(), |m| m.encryption.is_some_and(|e| e.failed)).await;
    assert!(unreadable.body.is_none(), "no fallback text shown as if it were the message");

    // Bob rebuilt the session and told alice's device with a key transport.
    let bob_jid = bob.jid();
    alice
        .wait_for("bob's new session", |e| {
            matches!(e, XmppEvent::DevicesChanged { jid } if *jid == bob_jid).then_some(())
        })
        .await;
    alice.account.send_message(&bob.jid(), "after the repair", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "after the repair").await;
    bob.account.send_message(&alice.jid(), "all good", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "all good").await;
    let seen: Vec<Option<String>> = alice
        .account
        .messages(&bob.jid(), None, 20)
        .await
        .expect("page")
        .messages
        .into_iter()
        .map(|m| m.body)
        .collect();
    assert_eq!(
        seen,
        vec![Some("hi".into()), Some("hey".into()), Some("after the repair".into()), Some("all good".into())],
        "the key transport left nothing visible"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_list_node_with_other_settings_is_reconfigured_and_merged() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("carol").await;
    let alice = server.connect("alice").await;
    let own = alice.account.own_device_id();
    // Another client left the node readable by contacts only, and without this device.
    let other: minidom::Element =
        "<list xmlns='eu.siacs.conversations.axolotl'><device id='12345'/></list>".parse().expect("list");
    alice
        .account
        .pep_publish(
            xenia_xmpp::omemo::DEVICE_LIST_NODE,
            Some("current"),
            other,
            &[("pubsub#access_model", "presence")],
        )
        .await
        .expect("publishes");
    alice.account.disconnect().await;
    drop(alice);

    // On the next session the node is made public again (Quark refuses the publish options
    // until it's reconfigured) and this device joins the other one in the list.
    let _alice = server.connect("alice").await;
    let carol = server.connect("carol").await;
    let seen = devices(&carol, &server.jid("alice")).await;
    assert!(seen.contains(&own) && seen.contains(&12345), "a stranger reads the merged list: {seen:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_from_undecided_devices_are_flagged() {
    let server = quark_or_skip!();
    let (mut alice, bob) = pair(&server).await;
    bob.account.send_message(&alice.jid(), "hello", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "hello").await;
    let fingerprint = bob.account.own_fingerprint().await.expect("fingerprint");
    alice.account.verify_device(&bob.jid(), bob.account.own_device_id(), &fingerprint).await.expect("verifies");

    let tablet = server.connect_device("bob", "bob-tablet").await;
    assert!(devices(&tablet, &alice.jid()).await.len() == 1);
    tablet.account.send_message(&alice.jid(), "from the tablet", SendOptions::default()).await.expect("sends");
    let flagged = wait_encrypted(&mut alice, &bob.jid(), "from the tablet").await;
    let encryption = flagged.encryption.expect("details");
    assert_eq!(encryption.sender_trust, Some(DeviceTrust::Undecided));
    assert!(encryption.from_untrusted_device());
}

#[tokio::test(flavor = "multi_thread")]
async fn encrypted_files_upload_and_download() {
    let server = quark_or_skip!();
    let (alice, mut bob) = pair(&server).await;
    let bytes: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 253) as u8).collect();
    let path = server.dir.path().join("secret.png");
    std::fs::write(&path, &bytes).expect("writes");

    let sent = alice.account.send_file(&bob.jid(), &path, "secret.png", "image/png").await.expect("sends");
    assert!(sent.encrypted);
    let url = sent.attachment.as_ref().map(|a| a.url.clone()).expect("attachment");
    assert!(url.starts_with("aesgcm://"), "{url}");
    let received = bob.wait_for_message("encrypted file", &alice.jid(), |m| m.attachment.is_some()).await;
    assert!(received.encrypted && received.body.is_none());
    let attachment = received.attachment.expect("attachment");
    assert_eq!(attachment.url, url);
    assert_eq!(attachment.name.as_deref(), Some("secret.png"));

    let target = server.dir.path().join("got.png");
    let size = bob.account.download_to(&attachment.url, &target, 1 << 20, None).await.expect("downloads");
    assert_eq!(size, bytes.len() as u64);
    assert_eq!(std::fs::read(&target).expect("reads"), bytes);

    // The server only ever had ciphertext: the same URL without the key gives noise and a tag.
    let https = format!("https://{}", url.trim_start_matches("aesgcm://").split('#').next().expect("location"));
    let raw = server.dir.path().join("raw.bin");
    bob.account.download_to(&https, &raw, 1 << 20, None).await.expect("downloads the blob");
    let blob = std::fs::read(&raw).expect("reads");
    assert_eq!(blob.len(), bytes.len() + 16);
    assert_ne!(&blob[..bytes.len()], &bytes[..]);

    // A wrong key is caught and leaves nothing behind.
    let (location, fragment) = url.split_once('#').expect("fragment");
    let mut key = fragment.to_owned();
    key.replace_range(60..62, if &fragment[60..62] == "00" { "01" } else { "00" });
    let tampered = format!("{location}#{key}");
    let bad = server.dir.path().join("bad.png");
    assert!(bob.account.download_to(&tampered, &bad, 1 << 20, None).await.is_err());
    assert!(!bad.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_private_room_encrypts_for_every_member_and_public_rooms_cannot() {
    let server = quark_or_skip!();
    for user in ["alice", "bob", "carol"] {
        server.create_user(user).await;
    }
    let mut alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    let mut carol = server.connect("carol").await;
    let team = room("inner-circle");
    alice.account.create_room(&team, "alice", RoomOptions::default()).await.expect("creates");
    for invitee in [bob.jid(), carol.jid()] {
        alice.account.invite_to_room(&team, &invitee, None, true).await.expect("invites");
    }
    // The invitations made them members; joining before the room handled them is refused.
    for client in [&mut bob, &mut carol] {
        let room = team.clone();
        client
            .wait_for("the invitation", |e| {
                matches!(e, XmppEvent::RoomInvite { room: r, .. } if *r == room).then_some(())
            })
            .await;
    }
    bob.account.join_room(&team, "bob", None).await.expect("joins");
    carol.account.join_room(&team, "carol", None).await.expect("joins");
    for client in [&mut alice, &mut bob] {
        let account = client.account.clone();
        let room = team.clone();
        client
            .wait_for("everyone in the room", |e| {
                matches!(e, XmppEvent::OccupantsChanged { room: r } if *r == room)
                    .then(|| account.occupants(&room))
                    .filter(|o| o.len() == 3 && o.iter().all(|o| o.jid.is_some()))
            })
            .await;
    }
    for client in [&alice, &bob, &carol] {
        assert!(client.account.encryption_state(&team).await.expect("state").is_on());
    }

    let sent = alice.account.send_message(&team, "eyes only", SendOptions::default()).await.expect("sends");
    assert!(sent.encrypted);
    let at_bob = wait_encrypted(&mut bob, &team, "eyes only").await;
    assert_eq!(at_bob.sender.nick.as_deref(), Some("alice"));
    wait_encrypted(&mut carol, &team, "eyes only").await;
    bob.account.send_message(&team, "understood", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &team, "understood").await;
    wait_encrypted(&mut carol, &team, "understood").await;
    let mine = alice.account.messages(&team, None, 10).await.expect("page").messages;
    assert_eq!(
        mine.iter().filter(|m| m.body.as_deref() == Some("eyes only")).count(),
        1,
        "the room's echo merged into what alice sent"
    );

    // Read markers in a small private room: alice learns her message was read.
    bob.account.mark_read(&team).await.expect("marks read");
    alice.wait_for_update("displayed in the room", sent.id, |m| m.displayed).await;

    // A public room can't be encrypted: it says so, and refuses to pretend.
    let lobby = room("lobby");
    let open = RoomOptions { members_only: false, public: true, non_anonymous: false, ..RoomOptions::default() };
    alice.account.create_room(&lobby, "alice", open).await.expect("creates");
    assert_eq!(alice.account.encryption_state(&lobby).await.expect("state"), EncryptionState::Unavailable);
    assert!(matches!(
        alice.account.set_encryption(&lobby, true).await,
        Err(XmppError::Encryption(EncryptionError::NotPossible))
    ));
    let plain = alice.account.send_message(&lobby, "hello all", SendOptions::default()).await.expect("sends");
    assert!(!plain.encrypted);
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_encryption_off_is_kept_and_on_without_devices_fails() {
    let server = quark_or_skip!();
    let (alice, mut bob) = pair(&server).await;
    alice.account.set_encryption(&bob.jid(), false).await.expect("turns off");
    assert_eq!(alice.account.encryption_state(&bob.jid()).await.expect("state"), EncryptionState::Off);
    let sent = alice.account.send_message(&bob.jid(), "in the clear", SendOptions::default()).await.expect("sends");
    assert!(!sent.encrypted);
    let got = bob.wait_for_body(&alice.jid(), "in the clear").await;
    assert!(!got.encrypted);
    alice.account.set_encryption(&bob.jid(), true).await.expect("turns on");
    alice.account.send_message(&bob.jid(), "secret again", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "secret again").await;

    // Someone without any OMEMO device: encryption on by choice fails the send, by name.
    let nobody = BareJid::new(&format!("nobody@{}", common::DOMAIN)).expect("jid");
    assert_eq!(alice.account.encryption_state(&nobody).await.expect("state"), EncryptionState::Off);
    alice.account.set_encryption(&nobody, true).await.expect("turns on");
    let refused = alice.account.send_message(&nobody, "hello?", SendOptions::default()).await;
    assert_eq!(refused.err(), Some(XmppError::Encryption(EncryptionError::NoDevices { jid: nobody.clone() })));
    assert!(alice.account.messages(&Jid::from(nobody), None, 10).await.expect("page").messages.is_empty());
}

/// A well-formed `OMEMOAuthenticatedMessage` whose tag can't verify: what OMEMO 2 sessions that
/// drifted apart produce.
fn undecryptable_omemo_2_message() -> Vec<u8> {
    let mut inner = vec![0x08, 5, 0x10, 0, 0x1a, 32, 9];
    inner.extend([0; 31]);
    inner.extend([0x22, 16]);
    inner.extend([0x5A; 16]);
    let mut message = vec![0x0a, 16];
    message.extend([0xAB; 16]);
    message.extend([0x12, inner.len() as u8]);
    message.extend(inner);
    message
}

fn omemo_2_stanza(from: &Client, to: &Client, id: &str) -> String {
    format!(
        "<message xmlns='jabber:client' to='{to}' type='chat' id='{id}'>\
           <encrypted xmlns='urn:xmpp:omemo:2'><header sid='{sid}'><keys jid='{to}'>\
             <key rid='{rid}'>{key}</key></keys></header><payload>{payload}</payload></encrypted>\
           <body>encrypted</body><store xmlns='urn:xmpp:hints'/></message>",
        to = to.jid(),
        sid = from.account.own_device_id(),
        rid = to.account.own_device_id(),
        key = base64(&undecryptable_omemo_2_message()),
        payload = base64(&[2; 16]),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn both_versions_are_published_under_one_device_id() {
    let server = quark_or_skip!();
    let (alice, bob) = pair(&server).await;
    let listed = alice.account.omemo_devices(&bob.jid()).await.expect("devices");
    let device = listed.iter().find(|d| d.device_id == bob.account.own_device_id()).expect("bob's device");
    assert_eq!(device.versions, vec![OmemoVersion::V03, OmemoVersion::V2]);
    assert_eq!(device.fingerprint, Some(bob.account.own_fingerprint().await.expect("fingerprint")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_without_omemo_2_gets_0_3_and_everyone_reads_it() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    let old_dir = tempfile::tempdir().expect("tempdir");
    let mut bob_old = server.connect_with("bob", old_dir.path(), |config| config.omemo2 = false).await;
    let listed = alice.account.omemo_devices(&bob.jid()).await.expect("devices");
    let old = listed.iter().find(|d| d.device_id == bob_old.account.own_device_id()).expect("the old device");
    assert_eq!(old.versions, vec![OmemoVersion::V03]);
    assert_eq!(
        alice.account.encryption_state(&bob.jid()).await.expect("state"),
        EncryptionState::On { version: OmemoVersion::V03 }
    );

    alice.account.send_message(&bob.jid(), "for every device", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "for every device").await;
    wait_encrypted(&mut bob_old, &alice.jid(), "for every device").await;
    bob_old.account.send_message(&alice.jid(), "from the old one", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "from the old one").await;
    wait_encrypted(&mut bob, &alice.jid(), "from the old one").await;
    bob.account.send_message(&alice.jid(), "from the new one", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "from the new one").await;
    wait_encrypted(&mut bob_old, &alice.jid(), "from the new one").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_omemo_2_message_without_a_session_is_answered_with_a_new_one() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    while alice.events.try_recv().is_ok() {}
    // Bob never got a session with alice's device: he builds one and tells her.
    alice
        .account
        .send_raw_for_tests(omemo_2_stanza(&alice, &bob, "lost-1").parse().expect("stanza"))
        .await
        .expect("sends");
    let unreadable =
        bob.wait_for_message("the unreadable message", &alice.jid(), |m| m.encryption.is_some_and(|e| e.failed)).await;
    assert!(unreadable.body.is_none());
    let bob_jid = bob.jid();
    alice
        .wait_for("bob's new session", |e| {
            matches!(e, XmppEvent::DevicesChanged { jid } if *jid == bob_jid).then_some(())
        })
        .await;
    alice.account.send_message(&bob.jid(), "after the new session", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "after the new session").await;
    bob.account.send_message(&alice.jid(), "and back", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "and back").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_omemo_2_session_that_stops_decrypting_waits_for_a_reset() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    alice.account.send_message(&bob.jid(), "hi", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "hi").await;
    bob.account.send_message(&alice.jid(), "hey", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "hey").await;

    alice
        .account
        .send_raw_for_tests(omemo_2_stanza(&alice, &bob, "drift-1").parse().expect("stanza"))
        .await
        .expect("sends");
    bob.wait_for_message("the unreadable message", &alice.jid(), |m| m.encryption.is_some_and(|e| e.failed)).await;
    // The session still works for genuine messages: nothing was rebuilt behind anyone's back.
    alice.account.send_message(&bob.jid(), "still the same session", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "still the same session").await;

    while alice.events.try_recv().is_ok() {}
    bob.account.reset_omemo_session(&alice.jid(), alice.account.own_device_id()).await.expect("resets");
    let bob_jid = bob.jid();
    alice
        .wait_for("bob's new session", |e| {
            matches!(e, XmppEvent::DevicesChanged { jid } if *jid == bob_jid).then_some(())
        })
        .await;
    alice.account.send_message(&bob.jid(), "after the reset", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice.jid(), "after the reset").await;
    bob.account.send_message(&alice.jid(), "all good", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &bob.jid(), "all good").await;
}

/// Bob's stanza for alice with elements added beside its encryption, as a server could.
async fn tampered(bob: &Client, alice: &Client, body: &str, correcting: Option<&str>, added: &str) -> minidom::Element {
    let mut stanza = bob.account.compose_for_tests(&alice.jid(), body, correcting).await.expect("composes");
    for element in format!("<x xmlns='jabber:client'>{added}</x>").parse::<minidom::Element>().expect("xml").children()
    {
        stanza.append_child(element.clone());
    }
    stanza
}

// The copies beside the encryption used to decide what an OMEMO 2 message corrected, answered
// and how much of its text was a quote, so whoever relays it could change or redirect it.
#[tokio::test(flavor = "multi_thread")]
async fn elements_beside_an_omemo_2_message_change_nothing_about_it() {
    let server = quark_or_skip!();
    let (mut alice, bob) = pair(&server).await;
    let original = bob.account.send_message(&alice.jid(), "the original", SendOptions::default()).await.expect("sends");
    let received = wait_encrypted(&mut alice, &bob.jid(), "the original").await;
    let wire_id = original.message_id.clone().expect("id");

    let added = format!(
        "<replace xmlns='urn:xmpp:message-correct:0' id='{wire_id}'/>\
         <reply xmlns='urn:xmpp:reply:0' id='{wire_id}'/>\
         <fallback xmlns='urn:xmpp:fallback:0' for='urn:xmpp:reply:0'><body start='0' end='6'/></fallback>"
    );
    let stanza = tampered(&bob, &alice, "a new message", None, &added).await;
    bob.account.send_raw_for_tests(stanza).await.expect("sends");
    let new = wait_encrypted(&mut alice, &bob.jid(), "a new message").await;
    assert!(new.reply_to.is_none(), "not made an answer to the original");
    let kept = alice.account.message(received.id).await.expect("ok").expect("exists");
    assert_eq!((kept.body.as_deref(), kept.is_edited), (Some("the original"), false));

    // A genuine correction travels inside the envelope only, and applies.
    let correction =
        bob.account.compose_for_tests(&alice.jid(), "the corrected one", Some(&wire_id)).await.expect("composes");
    assert!(correction.get_child("replace", "urn:xmpp:message-correct:0").is_none(), "nothing in the clear");
    bob.account.send_raw_for_tests(correction).await.expect("sends");
    alice.wait_for_update("the correction", received.id, |m| m.body.as_deref() == Some("the corrected one")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn replies_reactions_and_retractions_reach_devices_of_both_versions() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair(&server).await;
    let old_dir = tempfile::tempdir().expect("tempdir");
    let mut bob_old = server.connect_with("bob", old_dir.path(), |config| config.omemo2 = false).await;
    let old_id = bob_old.account.own_device_id();
    let deadline = tokio::time::Instant::now() + common::WAIT;
    while !devices(&alice, &bob.jid()).await.contains(&old_id) || !devices(&bob, &bob.jid()).await.contains(&old_id) {
        assert!(tokio::time::Instant::now() < deadline, "bob's old device never showed up");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let first =
        bob.account.send_message(&alice.jid(), "what do you think?", SendOptions::default()).await.expect("sends");
    let at_alice = wait_encrypted(&mut alice, &bob.jid(), "what do you think?").await;
    let options = SendOptions { reply_to: Some(at_alice.id), ..SendOptions::default() };
    alice.account.send_message(&bob.jid(), "yes", options).await.expect("sends");
    for client in [&mut bob, &mut bob_old] {
        let answer = wait_encrypted(client, &alice.jid(), "yes").await;
        assert!(answer.reply_to.is_some(), "the answer knows what it answers");
    }

    alice.account.react(at_alice.id, &["👍".to_owned()]).await.expect("reacts");
    bob.wait_for_update("the reaction", first.id, |m| m.reactions.iter().any(|r| r.emoji == "👍")).await;
    let at_old = bob_old.account.messages(&alice.jid(), None, 10).await.expect("page").messages;
    let at_old =
        at_old.iter().find(|m| m.body.as_deref() == Some("what do you think?")).expect("bob's old device has it");
    bob_old.wait_for_update("the reaction", at_old.id, |m| m.reactions.iter().any(|r| r.emoji == "👍")).await;

    let mine = alice.account.send_message(&bob.jid(), "oops", SendOptions::default()).await.expect("sends");
    let at_bob = wait_encrypted(&mut bob, &alice.jid(), "oops").await;
    let at_bob_old = wait_encrypted(&mut bob_old, &alice.jid(), "oops").await;
    alice.account.retract_message(mine.id).await.expect("retracts");
    bob.wait_for_update("the retraction", at_bob.id, |m| m.retraction.is_some()).await;
    bob_old.wait_for_update("the retraction", at_bob_old.id, |m| m.retraction.is_some()).await;
}

/// Publishes `devices` as `who`'s device list in both versions, as a raw PEP publish.
async fn publish_device_lists(who: &Client, devices: &[u32]) {
    let v03: String = devices.iter().map(|id| format!("<device id='{id}'/>")).collect();
    let lists = [
        (
            "eu.siacs.conversations.axolotl.devicelist",
            format!("<list xmlns='eu.siacs.conversations.axolotl'>{v03}</list>"),
        ),
        ("urn:xmpp:omemo:2:devices", format!("<devices xmlns='urn:xmpp:omemo:2'>{v03}</devices>")),
    ];
    for (n, (node, list)) in lists.iter().enumerate() {
        let iq = format!(
            "<iq xmlns='jabber:client' type='set' id='list-{n}'><pubsub xmlns='http://jabber.org/protocol/pubsub'>\
             <publish node='{node}'><item id='current'>{list}</item></publish></pubsub></iq>"
        );
        who.account.send_raw_for_tests(iq.parse().expect("iq")).await.expect("publishes");
    }
}

// In rooms a message's account is the room's word for it. A first key exchange from a device
// the account itself doesn't list used to be taken as that account's identity all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_room_member_s_new_device_counts_only_if_their_account_lists_it() {
    let server = quark_or_skip!();
    for user in ["alice", "carol"] {
        server.create_user(user).await;
    }
    let mut alice = server.connect("alice").await;
    let mut carol = server.connect("carol").await;
    let carol_dir = tempfile::tempdir().expect("tempdir");
    let mut carol_new = server.connect_in("carol", carol_dir.path()).await;
    let team = room("vouched");
    alice.account.create_room(&team, "alice", RoomOptions::default()).await.expect("creates");
    alice.account.invite_to_room(&team, &carol.jid(), None, true).await.expect("invites");
    let room_jid = team.clone();
    carol
        .wait_for("the invitation", |e| {
            matches!(e, XmppEvent::RoomInvite { room, .. } if *room == room_jid).then_some(())
        })
        .await;
    carol.account.join_room(&team, "carol", None).await.expect("joins");
    carol_new.account.join_room(&team, "carol-too", None).await.expect("joins");
    for client in [&mut alice, &mut carol_new] {
        let account = client.account.clone();
        let room = team.clone();
        client
            .wait_for("everyone in the room", |e| {
                matches!(e, XmppEvent::OccupantsChanged { room: r } if *r == room)
                    .then(|| account.occupants(&room))
                    .filter(|o| o.len() == 3 && o.iter().all(|o| o.jid.is_some()))
            })
            .await;
    }
    let stanza =
        carol_new.account.compose_for_tests(&team, "from a device nobody vouched for", None).await.expect("composes");
    let new_id = carol_new.account.own_device_id();
    drop(carol_new);
    // Carol's account lists only her first device now; the message goes out under her nick.
    publish_device_lists(&carol, &[carol.account.own_device_id()]).await;
    carol.account.send_raw_for_tests(stanza).await.expect("sends");
    let refused =
        alice.wait_for_message("the refused message", &team, |m| m.encryption.is_some_and(|e| e.failed)).await;
    assert!(refused.body.is_none());
    assert!(
        alice
            .account
            .omemo_devices(&carol.jid())
            .await
            .expect("devices")
            .iter()
            .all(|d| d.device_id != new_id || d.trust.is_none()),
        "no identity was learned for it"
    );

    // Her listed device is fine.
    carol.account.send_message(&team, "from my own device", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut alice, &team, "from my own device").await;
    assert!(refused.encryption.is_some_and(|e| e.retrying), "kept to try again");

    // Once her account lists the device, the refused message reads, the next time alice connects.
    publish_device_lists(&carol, &[carol.account.own_device_id(), new_id]).await;
    alice.account.disconnect().await;
    drop(alice);
    let mut alice = server.connect("alice").await;
    alice.account.join_room(&team, "alice", None).await.expect("joins");
    alice
        .wait_for_update("the retried message", refused.id, |m| {
            m.body.as_deref() == Some("from a device nobody vouched for") && m.encryption.is_some_and(|e| !e.failed)
        })
        .await;
}

/// Every message stored in `conversation`, oldest first, and the ones that didn't decrypt.
async fn unreadable(client: &Client, conversation: &BareJid) -> (usize, Vec<String>) {
    let page = client.account.messages(conversation, None, 1000).await.expect("page");
    let failed = page
        .messages
        .iter()
        .filter(|m| m.encryption.is_some_and(|e| e.failed))
        .map(|m| format!("{:?} at {}", m.id, m.timestamp_ms))
        .collect();
    (page.messages.len(), failed)
}

/// Waits until `client` has `count` messages from `conversation`.
async fn wait_for_count(client: &mut Client, conversation: &BareJid, count: usize) {
    let deadline = tokio::time::Instant::now() + common::WAIT;
    loop {
        let page = client.account.messages(conversation, None, 1000).await.expect("page");
        if page.messages.len() >= count {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "only {} of {count} messages arrived", page.messages.len());
        let _ = tokio::time::timeout(std::time::Duration::from_millis(300), client.events.recv()).await;
    }
}

// A day of real use: a contact on OMEMO 0.3 only (as Conversations and Monal are), my phone
// and my Mac on Xenia, the phone away for a while and its notification extension opening the
// same store to fetch, long one-sided runs on both sides. Every message stays readable everywhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_day_of_chatting_with_a_0_3_contact_on_two_devices_stays_readable() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let phone_dir = server.dir.path().join("alice-phone");
    let mut phone = server.connect_in("alice", &phone_dir).await;
    let only_0_3 = |config: &mut xenia_xmpp::AccountConfig| config.omemo2 = false;
    let mut bob = server.connect_with("bob", &server.dir.path().join("bob-0.3"), only_0_3).await;
    common::befriend(&mut phone, &mut bob).await;
    let mut mac = server.connect_device("alice", "alice-mac").await;
    let (alice_jid, bob_jid) = (phone.jid(), bob.jid());
    let mut sent = 0;
    let say = |from: &Client, to: &BareJid, text: String| {
        let (account, to) = (from.account.clone(), to.clone());
        async move { account.send_message(&to, &text, SendOptions::default()).await.expect("sends") }
    };

    for i in 0..10 {
        say(&bob, &alice_jid, format!("hi {i}")).await;
        sent += 1;
    }
    say(&phone, &bob_jid, "hello from the phone".into()).await;
    sent += 1;
    wait_for_count(&mut mac, &bob_jid, sent).await;

    // The phone goes away; bob keeps writing and the Mac answers.
    phone.account.pause().await;
    for i in 0..60 {
        say(&bob, &alice_jid, format!("while the phone sleeps {i}")).await;
        sent += 1;
        if i % 20 == 19 {
            say(&mac, &bob_jid, format!("mac answers {i}")).await;
            sent += 1;
        }
    }
    wait_for_count(&mut mac, &bob_jid, sent).await;

    // A push: the extension opens the same store, catches up and goes.
    let extension = server.connect_in("alice", &phone_dir).await;
    wait_for_count(
        &mut Client { account: extension.account.clone(), events: extension.account.subscribe() },
        &bob_jid,
        sent,
    )
    .await;
    extension.account.disconnect().await;
    drop(extension);

    // More while the phone is still away, then the app comes back.
    for i in 0..5 {
        say(&bob, &alice_jid, format!("after the push {i}")).await;
        sent += 1;
    }
    phone.account.resume();
    phone.wait_connected().await;
    wait_for_count(&mut phone, &bob_jid, sent).await;
    say(&phone, &bob_jid, "back on the phone".into()).await;
    sent += 1;
    for i in 0..60 {
        say(&phone, &bob_jid, format!("phone run {i}")).await;
        sent += 1;
    }
    say(&bob, &alice_jid, "got them".into()).await;
    sent += 1;
    for client in [&mut phone, &mut mac, &mut bob] {
        let other = if client.jid() == bob_jid { alice_jid.clone() } else { bob_jid.clone() };
        wait_for_count(client, &other, sent).await;
        let (count, failed) = unreadable(client, &other).await;
        assert!(
            failed.is_empty(),
            "{} of {count} messages at {} didn't decrypt: {failed:?}",
            failed.len(),
            client.jid()
        );
    }
}

// Reconnecting reads the archive from the last page it caught up to, so everything that came
// in live since is read again. Decrypting those again (a conversation's older ratchet chains
// are gone) looked like a broken session: it was rebuilt, and what the contact had already
// sent under the old one never decrypted.
#[tokio::test(flavor = "multi_thread")]
async fn reconnecting_after_a_lively_chat_breaks_no_session() {
    let server = quark_or_skip!();
    let (mut alice, mut bob) = pair_on_0_3(&server).await;
    let (alice_jid, bob_jid) = (alice.jid(), bob.jid());
    let mut count = 0;
    for turn in 0..8 {
        bob.account.send_message(&alice_jid, &format!("bob {turn}"), SendOptions::default()).await.expect("sends");
        wait_encrypted(&mut alice, &bob_jid, &format!("bob {turn}")).await;
        alice.account.send_message(&bob_jid, &format!("alice {turn}"), SendOptions::default()).await.expect("sends");
        wait_encrypted(&mut bob, &alice_jid, &format!("alice {turn}")).await;
        count += 2;
    }
    alice.account.disconnect().await;
    drop(alice);
    for i in 0..30 {
        bob.account.send_message(&alice_jid, &format!("while away {i}"), SendOptions::default()).await.expect("sends");
        count += 1;
    }
    let only_0_3 = |config: &mut xenia_xmpp::AccountConfig| config.omemo2 = false;
    let mut alice = server.connect_with("alice", &server.dir.path().join("alice-0.3"), only_0_3).await;
    for i in 0..3 {
        bob.account.send_message(&alice_jid, &format!("after {i}"), SendOptions::default()).await.expect("sends");
        count += 1;
    }
    wait_for_count(&mut alice, &bob_jid, count).await;
    let (stored, failed) = unreadable(&alice, &bob_jid).await;
    assert!(failed.is_empty(), "{} of {stored} didn't decrypt: {failed:?}", failed.len());
    let page = alice.account.messages(&bob_jid, None, 1000).await.expect("page");
    let bodies: Vec<&str> = page.messages.iter().filter_map(|m| m.body.as_deref()).collect();
    assert!(bodies.ends_with(&["while away 29", "after 0", "after 1", "after 2"]), "{bodies:?}");
}

// A new device of mine signs in. What my other device and my contact send right after must
// be encrypted for it too: they learn of it from the device list it publishes, not from a
// refresh of their own.
#[tokio::test(flavor = "multi_thread")]
async fn messages_sent_right_after_a_new_device_signs_in_reach_it() {
    let server = quark_or_skip!();
    let (mut phone, mut bob) = pair(&server).await;
    let (alice_jid, bob_jid) = (phone.jid(), bob.jid());
    phone.account.send_message(&bob_jid, "before the mac", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut bob, &alice_jid, "before the mac").await;
    bob.account.send_message(&alice_jid, "hi before", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut phone, &bob_jid, "hi before").await;

    let mut mac = server.connect_device("alice", "alice-mac").await;
    phone.account.send_message(&bob_jid, "from the phone", SendOptions::default()).await.expect("sends");
    let copy = wait_encrypted(&mut mac, &bob_jid, "from the phone").await;
    assert!(copy.is_outgoing);
    bob.account.send_message(&alice_jid, "from bob", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut mac, &bob_jid, "from bob").await;
}

// A device that signs in later finds the conversation's history in the archive, encrypted for
// the devices that existed then. It can never read those, so it doesn't show them at all, and
// what comes after reads as usual.
#[tokio::test(flavor = "multi_thread")]
async fn history_from_before_a_device_signed_in_is_not_shown_there() {
    let server = quark_or_skip!();
    let (mut phone, mut bob) = pair(&server).await;
    let (alice_jid, bob_jid) = (phone.jid(), bob.jid());
    for i in 0..3 {
        bob.account.send_message(&alice_jid, &format!("old {i}"), SendOptions::default()).await.expect("sends");
        wait_encrypted(&mut phone, &bob_jid, &format!("old {i}")).await;
        phone.account.send_message(&bob_jid, &format!("old reply {i}"), SendOptions::default()).await.expect("sends");
        wait_encrypted(&mut bob, &alice_jid, &format!("old reply {i}")).await;
    }
    // Archive timestamps have second precision: keep the history clearly older.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

    let mut mac = server.connect_device("alice", "alice-mac").await;
    let page = mac.account.messages(&bob_jid, None, 100).await.expect("page");
    assert!(page.messages.is_empty(), "nothing from before is shown: {} rows", page.messages.len());
    let conversation = mac.account.conversation(&bob_jid).await.expect("reads");
    assert!(conversation.as_ref().is_none_or(|c| c.last_message.is_none() && c.unread_count == 0));

    bob.account.send_message(&alice_jid, "new", SendOptions::default()).await.expect("sends");
    wait_encrypted(&mut mac, &bob_jid, "new").await;
    let page = mac.account.messages(&bob_jid, None, 100).await.expect("page");
    let bodies: Vec<_> = page.messages.iter().map(|m| m.body.as_deref()).collect();
    assert_eq!(bodies, vec![Some("new")]);
    let conversation = mac.account.conversation(&bob_jid).await.expect("reads").expect("exists");
    assert_eq!(conversation.last_message.and_then(|m| m.body).as_deref(), Some("new"));
}

/// A message from `from` encrypted only for a device of `to` that isn't the one connected.
fn for_another_device(from: &Client, to: &Client, id: &str) -> minidom::Element {
    format!(
        "<message xmlns='jabber:client' to='{to}' type='chat' id='{id}'>\
           <encrypted xmlns='urn:xmpp:omemo:2'><header sid='{sid}'><keys jid='{to}'>\
             <key rid='{rid}'>{key}</key></keys></header><payload>{payload}</payload></encrypted>\
           <body>encrypted</body><store xmlns='urn:xmpp:hints'/></message>",
        to = to.jid(),
        sid = from.account.own_device_id(),
        rid = to.account.own_device_id().wrapping_add(1),
        key = base64(&undecryptable_omemo_2_message()),
        payload = base64(&[2; 16]),
    )
    .parse()
    .expect("stanza")
}

/// Whether `client` hears of a new session from `jid`'s devices within a few seconds.
async fn hears_a_new_session(client: &mut Client, jid: &BareJid) -> bool {
    let wait = tokio::time::timeout(std::time::Duration::from_secs(4), async {
        loop {
            match client.events.recv().await {
                Ok(XmppEvent::DevicesChanged { jid: j }) if j == *jid => return,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => std::future::pending::<()>().await,
            }
        }
    });
    wait.await.is_ok()
}

// Anyone could write to my other devices to have this one introduce itself, and so learn
// that it's online and which devices it has.
#[tokio::test(flavor = "multi_thread")]
async fn only_contacts_get_an_introduction_from_a_device_they_missed() {
    let server = quark_or_skip!();
    let (mut alice, bob) = pair(&server).await;
    server.create_user("mallory").await;
    let mut mallory = server.connect("mallory").await;
    while alice.events.try_recv().is_ok() {}
    while mallory.events.try_recv().is_ok() {}

    mallory.account.send_raw_for_tests(for_another_device(&mallory, &bob, "stranger-1")).await.expect("sends");
    assert!(!hears_a_new_session(&mut mallory, &bob.jid()).await, "a stranger got an introduction");

    alice.account.send_raw_for_tests(for_another_device(&alice, &bob, "contact-1")).await.expect("sends");
    assert!(hears_a_new_session(&mut alice, &bob.jid()).await, "a contact gets one");
}

// A correction that couldn't be decrypted at first was filled in as a message of its own once
// it could: the original never changed, and the correction showed as new.
#[tokio::test(flavor = "multi_thread")]
async fn a_correction_read_on_a_second_try_corrects_its_message() {
    let server = quark_or_skip!();
    for user in ["alice", "carol"] {
        server.create_user(user).await;
    }
    let mut alice = server.connect("alice").await;
    let mut carol = server.connect("carol").await;
    let carol_dir = tempfile::tempdir().expect("tempdir");
    let mut carol_new = server.connect_in("carol", carol_dir.path()).await;
    let team = room("second-try");
    alice.account.create_room(&team, "alice", RoomOptions::default()).await.expect("creates");
    alice.account.invite_to_room(&team, &carol.jid(), None, true).await.expect("invites");
    let room_jid = team.clone();
    carol
        .wait_for("the invitation", |e| {
            matches!(e, XmppEvent::RoomInvite { room, .. } if *room == room_jid).then_some(())
        })
        .await;
    carol.account.join_room(&team, "carol", None).await.expect("joins");
    carol_new.account.join_room(&team, "carol-too", None).await.expect("joins");
    for client in [&mut alice, &mut carol_new] {
        let account = client.account.clone();
        let room = team.clone();
        client
            .wait_for("everyone in the room", |e| {
                matches!(e, XmppEvent::OccupantsChanged { room: r } if *r == room)
                    .then(|| account.occupants(&room))
                    .filter(|o| o.len() == 3 && o.iter().all(|o| o.jid.is_some()))
            })
            .await;
    }
    let original = carol.account.send_message(&team, "first draft", SendOptions::default()).await.expect("sends");
    let at_alice = wait_encrypted(&mut alice, &team, "first draft").await;
    let wire_id = original.message_id.clone().expect("id");
    let correction = carol_new.account.compose_for_tests(&team, "final draft", Some(&wire_id)).await.expect("composes");
    let new_id = carol_new.account.own_device_id();
    // Gone for good, or it would list itself again.
    carol_new.account.disconnect().await;
    drop(carol_new);
    // Refused at first: carol's account doesn't list the device that wrote it.
    publish_device_lists(&carol, &[carol.account.own_device_id()]).await;
    let deadline = tokio::time::Instant::now() + common::WAIT;
    while devices(&alice, &carol.jid()).await.contains(&new_id) {
        assert!(tokio::time::Instant::now() < deadline, "alice still sees the device listed");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    carol.account.send_raw_for_tests(correction).await.expect("sends");
    let refused =
        alice.wait_for_message("the refused correction", &team, |m| m.encryption.is_some_and(|e| e.failed)).await;

    publish_device_lists(&carol, &[carol.account.own_device_id(), new_id]).await;
    alice.account.disconnect().await;
    drop(alice);
    let mut alice = server.connect("alice").await;
    alice.account.join_room(&team, "alice", None).await.expect("joins");
    alice
        .wait_for_update("the corrected message", at_alice.id, |m| {
            m.body.as_deref() == Some("final draft") && m.is_edited
        })
        .await;
    let deadline = tokio::time::Instant::now() + common::WAIT;
    while alice.account.message(refused.id).await.expect("reads").is_some() {
        assert!(tokio::time::Instant::now() < deadline, "the placeholder stayed");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let page = alice.account.messages(&team, None, 50).await.expect("page");
    let bodies: Vec<_> = page.messages.iter().filter_map(|m| m.body.as_deref()).collect();
    assert_eq!(bodies, vec!["final draft"], "one message, corrected");
}
