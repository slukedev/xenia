//! OMEMO 2 between Xenia devices, and alongside OMEMO 0.3: sessions, devices on different
//! versions in one message, shared identities and trust, tampering, replays and repair.

mod common;

use common::{Directory, device, device_with, jid, key_for, key_v2, read, read_v2, send, send_v2};
use xenia_omemo::sce::Envelope;
use xenia_omemo::{OmemoConfig, OmemoError, Recipients, SkipReason, Trust, Version, v2};
use xmpp_parsers::minidom::Element;

#[tokio::test]
async fn the_key_exchange_is_repeated_until_the_reply_and_then_dropped() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let alice_phone = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let bob_laptop = device("bob@example.net", &directory).await;

    let first = send_v2(&alice, &[&bob, &bob_laptop], &[&alice_phone], "hi bob", &directory).await;
    assert_eq!(
        (key_v2(&first, &bob), key_v2(&first, &bob_laptop), key_v2(&first, &alice_phone)),
        (Some(true), Some(true), Some(true))
    );
    assert_eq!(key_v2(&first, &alice), None, "never encrypts for itself");
    assert_eq!(first.keys.len(), 2, "keys grouped by account");

    let received = bob.decrypt_v2(alice.own_jid(), &first).await.expect("decrypts");
    assert!(received.new_session && received.republish_bundle && received.needs_reply);
    assert_eq!(received.fingerprint, alice.own_fingerprint().await.expect("fingerprint"));
    assert_eq!(received.trust, Trust::BlindlyTrusted);
    assert_eq!(read_v2(&bob_laptop, &alice, &first).await, "hi bob");
    assert_eq!(read_v2(&alice_phone, &alice, &first).await, "hi bob");

    let again = send_v2(&alice, &[&bob], &[], "still unanswered", &directory).await;
    assert_eq!(key_v2(&again, &bob), Some(true));
    let repeated = bob.decrypt_v2(alice.own_jid(), &again).await.expect("decrypts");
    assert!(!repeated.new_session, "the same exchange keeps the session");

    let reply = send_v2(&bob, &[&alice], &[], "hi alice", &directory).await;
    assert_eq!(key_v2(&reply, &alice), Some(false), "bob answers on alice's session");
    assert_eq!(read_v2(&alice, &bob, &reply).await, "hi alice");
    let third = send_v2(&alice, &[&bob], &[], "acknowledged", &directory).await;
    assert_eq!(key_v2(&third, &bob), Some(false));
    assert_eq!(read_v2(&bob, &alice, &third).await, "acknowledged");
}

#[tokio::test]
async fn an_empty_message_completes_the_session_and_shows_nothing() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let first = send_v2(&alice, &[&bob], &[], "hello", &directory).await;
    let received = bob.decrypt_v2(alice.own_jid(), &first).await.expect("decrypts");
    assert!(received.needs_reply);

    let recipients = Recipients { v03: Vec::new(), v2: vec![(alice.own_jid().clone(), vec![alice.device_id()])] };
    let empty = bob.encrypt_empty(&recipients, &directory).await.expect("encrypts").v2.expect("an OMEMO 2 element");
    assert!(empty.payload.is_none());
    let received = alice.decrypt_v2(bob.own_jid(), &empty).await.expect("decrypts");
    assert_eq!(received.plaintext, None);
    assert!(!received.needs_reply, "nothing to answer");
    let next = send_v2(&alice, &[&bob], &[], "on with it", &directory).await;
    assert_eq!(key_v2(&next, &bob), Some(false), "the empty message confirmed the session");
}

#[tokio::test]
async fn a_long_one_sided_chain_asks_for_one_heartbeat() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read_v2(&alice, &bob, &send_v2(&bob, &[&alice], &[], "start", &directory).await).await;
    let mut replies = Vec::new();
    for i in 0..60 {
        let message = send_v2(&alice, &[&bob], &[], &format!("{i}"), &directory).await;
        replies.push(bob.decrypt_v2(alice.own_jid(), &message).await.expect("decrypts").needs_reply);
    }
    let asked: Vec<usize> = replies.iter().enumerate().filter(|(_, ask)| **ask).map(|(i, _)| i).collect();
    assert_eq!(asked, vec![53], "the first message with counter 53, once");
}

#[tokio::test]
async fn devices_on_both_versions_get_one_message_with_two_elements() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob_old = device("bob@example.net", &directory).await;
    let bob_new = device("bob@example.net", &directory).await;

    let bob = jid("bob@example.net");
    let recipients = Recipients {
        v03: vec![(bob.clone(), vec![bob_old.device_id()])],
        v2: vec![(bob.clone(), vec![bob_new.device_id()])],
    };
    let envelope = Envelope::body("both", alice.own_jid(), &bob).seal();
    let outcome = alice.encrypt_message(&recipients, b"both", &envelope, &directory).await.expect("encrypts");
    let (legacy, current) = (outcome.v03.expect("0.3 element"), outcome.v2.expect("OMEMO 2 element"));
    assert_eq!(key_for(&legacy, &bob_old), Some(true));
    assert_eq!(key_for(&legacy, &bob_new), None);
    assert_eq!(key_v2(&current, &bob_new), Some(true));
    assert_eq!(key_v2(&current, &bob_old), None);
    assert_eq!(read(&bob_old, &alice, &legacy).await, "both");
    assert_eq!(read_v2(&bob_new, &alice, &current).await, "both");
    assert!(matches!(bob_old.decrypt_v2(alice.own_jid(), &current).await, Err(OmemoError::NotForThisDevice)));
}

#[tokio::test]
async fn a_recipient_needs_one_usable_device_in_either_version() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob_old = device("bob@example.net", &directory).await;
    let bob_new = device("bob@example.net", &directory).await;
    let bob = jid("bob@example.net");
    // The OMEMO 2 device has no bundle: the 0.3 one still makes the message possible.
    directory.fail(bob.clone(), bob_new.device_id());
    let recipients = Recipients {
        v03: vec![(bob.clone(), vec![bob_old.device_id()])],
        v2: vec![(bob.clone(), vec![bob_new.device_id()])],
    };
    let outcome = alice.encrypt_message(&recipients, b"x", b"x", &directory).await.expect("encrypts");
    assert!(outcome.v2.is_none());
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(
        (outcome.skipped[0].version, &outcome.skipped[0].reason),
        (Version::V2, &SkipReason::FetchFailed("remote-server-timeout".into()))
    );

    directory.fail(bob.clone(), bob_old.device_id());
    let carol = device("carol@example.com", &directory).await;
    let recipients = Recipients {
        v03: vec![(bob.clone(), vec![bob_old.device_id()])],
        v2: vec![(carol.own_jid().clone(), vec![carol.device_id()])],
    };
    let alice_fresh = device("alice@example.org", &directory).await;
    assert!(matches!(
        alice_fresh.encrypt_message(&recipients, b"x", b"x", &directory).await,
        Err(OmemoError::NoUsableDevices { jid, .. }) if jid == bob
    ));
}

#[tokio::test]
async fn one_identity_and_one_trust_entry_serve_both_versions() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read(&bob, &alice, &send(&alice, &[&bob], &[], "0.3", &directory).await).await;
    let fingerprint = bob.own_fingerprint().await.expect("fingerprint");
    alice.verify_device(bob.own_jid(), bob.device_id(), &fingerprint).await.expect("verifies");

    let received =
        bob.decrypt_v2(alice.own_jid(), &send_v2(&alice, &[&bob], &[], "2", &directory).await).await.expect("decrypts");
    assert_eq!(
        received.fingerprint,
        alice.own_fingerprint().await.expect("fingerprint"),
        "the same fingerprint in both"
    );
    let devices = alice.devices(bob.own_jid()).await.expect("lists");
    assert_eq!(devices.len(), 1, "one device, not one per version");
    assert_eq!(devices[0].trust, Trust::Verified, "trust carried over to OMEMO 2");
    assert_eq!(devices[0].session_versions, vec![Version::V03, Version::V2]);
    assert_eq!(devices[0].fingerprint, fingerprint);

    alice.distrust_device(bob.own_jid(), bob.device_id()).await.expect("distrusts");
    let outcome = alice.encrypt_v2(&[(bob.own_jid().clone(), vec![bob.device_id()])], &[], b"x", &directory).await;
    assert!(matches!(outcome, Err(OmemoError::NoUsableDevices { .. })), "distrust holds in both versions");
}

#[tokio::test]
async fn an_omemo_2_key_that_is_not_the_devices_0_3_key_is_a_changed_identity() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let mallory = device("mallory@example.net", &directory).await;
    read(&bob, &alice, &send(&alice, &[&bob], &[], "0.3", &directory).await).await;
    // Bob's device id, someone else's OMEMO 2 bundle.
    directory.put_v2(bob.own_jid().clone(), bob.device_id(), mallory.own_bundle_v2().await.expect("bundle"));
    let outcome = alice.encrypt_v2(&[(bob.own_jid().clone(), vec![bob.device_id()])], &[], b"x", &directory).await;
    match outcome {
        Err(OmemoError::NoUsableDevices { skipped, .. }) => assert_eq!(skipped[0].reason, SkipReason::IdentityChanged),
        other => panic!("expected a changed identity, got {other:?}"),
    }
}

#[tokio::test]
async fn new_devices_are_undecided_after_a_verification_in_omemo_2_too() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read_v2(&bob, &alice, &send_v2(&alice, &[&bob], &[], "hi", &directory).await).await;
    let fingerprint = bob.own_fingerprint().await.expect("fingerprint");
    alice.verify_device(bob.own_jid(), bob.device_id(), &fingerprint).await.expect("verifies");
    let tablet = device("bob@example.net", &directory).await;
    let outcome = alice
        .encrypt_v2(&[(bob.own_jid().clone(), vec![bob.device_id(), tablet.device_id()])], &[], b"x", &directory)
        .await
        .expect("encrypts for the verified one");
    assert_eq!(outcome.undecided().map(|(device, _)| device.device_id).collect::<Vec<_>>(), vec![tablet.device_id()]);
}

#[tokio::test]
async fn messages_decrypt_once_and_out_of_order() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let first = send_v2(&alice, &[&bob], &[], "one", &directory).await;
    let second = send_v2(&alice, &[&bob], &[], "two", &directory).await;
    assert_eq!(read_v2(&bob, &alice, &second).await, "two");
    assert_eq!(read_v2(&bob, &alice, &first).await, "one");
    assert!(matches!(bob.decrypt_v2(alice.own_jid(), &first).await, Err(OmemoError::Duplicate)));
    assert!(matches!(bob.decrypt_v2(alice.own_jid(), &second).await, Err(OmemoError::Duplicate)));
}

#[tokio::test]
async fn tampering_is_refused_and_changes_nothing() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read_v2(&alice, &bob, &send_v2(&bob, &[&alice], &[], "start", &directory).await).await;
    read_v2(&bob, &alice, &send_v2(&alice, &[&bob], &[], "ack", &directory).await).await;
    let genuine = send_v2(&alice, &[&bob], &[], "genuine", &directory).await;

    let mut forged = genuine.clone();
    forged.payload.as_mut().expect("payload")[0] ^= 1;
    assert!(matches!(bob.decrypt_v2(alice.own_jid(), &forged).await, Err(OmemoError::PayloadAuthentication)));
    let mut forged = genuine.clone();
    let key = &mut forged.keys[0].keys[0].data;
    let last = key.len() - 1;
    key[last] ^= 1;
    assert!(matches!(
        bob.decrypt_v2(alice.own_jid(), &forged).await,
        Err(OmemoError::Undecryptable { .. } | OmemoError::Malformed(_))
    ));
    let mut forged = genuine.clone();
    forged.payload = None;
    assert!(bob.decrypt_v2(alice.own_jid(), &forged).await.is_err(), "a message can't pose as empty");
    // Addressed to Bob but claiming to be from Carol: the session is Alice's, so it fails.
    assert!(bob.decrypt_v2(&jid("carol@example.com"), &genuine).await.is_err());
    assert_eq!(read_v2(&bob, &alice, &genuine).await, "genuine");
}

#[tokio::test]
async fn a_lost_session_is_rebuilt_with_an_empty_message() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read_v2(&bob, &alice, &send_v2(&alice, &[&bob], &[], "hello", &directory).await).await;
    read_v2(&alice, &bob, &send_v2(&bob, &[&alice], &[], "hello back", &directory).await).await;

    // Bob reinstalls: same account, new device, and Alice's next message is for the old one.
    let lost = send_v2(&alice, &[&bob], &[], "lost", &directory).await;
    let bob_again = device("bob@example.net", &directory).await;
    let mut readdressed = lost.clone();
    readdressed.keys[0].keys[0].rid = bob_again.device_id();
    assert!(matches!(
        bob_again.decrypt_v2(alice.own_jid(), &readdressed).await,
        Err(OmemoError::BrokenSession { device_id, .. }) if device_id == alice.device_id()
    ));
    let repair = bob_again
        .rebuild(alice.own_jid(), alice.device_id(), Version::V2, &directory)
        .await
        .expect("rebuilds")
        .expect("not within the cooldown");
    let empty = repair.v2.expect("an OMEMO 2 element");
    assert!(empty.payload.is_none());
    let received = alice.decrypt_v2(bob_again.own_jid(), &empty).await.expect("decrypts");
    assert!(received.new_session && received.plaintext.is_none());
    assert_eq!(
        read_v2(&bob_again, &alice, &send_v2(&alice, &[&bob_again], &[], "back on", &directory).await).await,
        "back on"
    );
    assert!(
        bob_again.rebuild(alice.own_jid(), alice.device_id(), Version::V2, &directory).await.expect("asks").is_none()
    );
}

#[tokio::test]
async fn a_used_prekey_serves_one_exchange_and_goes_once_confirmed() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let mut config = OmemoConfig::default();
    config.prekey_count = 1;
    config.prekey_refill_threshold = 1;
    let bob = device_with("bob@example.net", &directory, config).await;
    let stale = directory.get_v2(bob.own_jid(), bob.device_id()).expect("bundle");

    let first = send_v2(&alice, &[&bob], &[], "first", &directory).await;
    assert!(bob.decrypt_v2(alice.own_jid(), &first).await.expect("decrypts").republish_bundle);
    let fresh = bob.own_bundle_v2().await.expect("bundle");
    assert_ne!(fresh.prekeys, stale.prekeys, "the used prekey left the bundle");

    // Carol still has the old bundle: its only prekey is taken.
    let carol = device("carol@example.com", &directory).await;
    directory.put_v2(bob.own_jid().clone(), bob.device_id(), stale);
    let from_carol = send_v2(&carol, &[&bob], &[], "too late", &directory).await;
    assert!(matches!(bob.decrypt_v2(carol.own_jid(), &from_carol).await, Err(OmemoError::Undecryptable { .. })));

    // The exchange replayed after the session moved on is recognised.
    let reply = send_v2(&bob, &[&alice], &[], "reply", &directory).await;
    read_v2(&alice, &bob, &reply).await;
    read_v2(&bob, &alice, &send_v2(&alice, &[&bob], &[], "confirmed", &directory).await).await;
    assert!(matches!(bob.decrypt_v2(alice.own_jid(), &first).await, Err(OmemoError::Duplicate)));
}

#[tokio::test]
async fn a_message_on_the_previous_signed_prekey_still_decrypts() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let before = bob.own_bundle_v2().await.expect("bundle").spk_id;
    let in_flight = send_v2(&alice, &[&bob], &[], "before the rotation", &directory).await;
    bob.rotate_signed_prekey().await.expect("rotates");
    assert_ne!(bob.own_bundle_v2().await.expect("bundle").spk_id, before);
    assert_eq!(read_v2(&bob, &alice, &in_flight).await, "before the rotation");
}

#[tokio::test]
async fn our_bundle_and_device_list_have_the_wire_form() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bundle = alice.own_bundle_v2().await.expect("bundle");
    let element = Element::from(bundle.clone());
    assert!(element.is("bundle", v2::NS));
    assert_eq!(element.get_child("prekeys", v2::NS).map(|p| p.children().count()), Some(100));
    assert_eq!(v2::Bundle::try_from(element).expect("parses"), bundle);

    let list = alice.own_device_list_update_v2(Some(&v2::DeviceList { devices: vec![7] })).expect("adds us");
    assert_eq!(list.devices, vec![7, alice.device_id()]);
    assert!(alice.own_device_list_update_v2(Some(&list)).is_none());
    let xml = String::from(&Element::from(list));
    assert!(xml.contains(&format!("<device id='{}'/>", alice.device_id())), "{xml}");
}

// A server that edits device lists could otherwise take OMEMO 2's protections away from a
// device: drop it from the OMEMO 2 list and everyone falls back to OMEMO 0.3 for it.
#[tokio::test]
async fn a_device_listed_for_omemo_2_never_gets_0_3_again() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let only_0_3 = Recipients { v03: vec![(bob.own_jid().clone(), vec![bob.device_id()])], v2: Vec::new() };
    assert!(alice.encrypt_message(&only_0_3, b"x", b"x", &directory).await.is_ok(), "an OMEMO 0.3 device");

    alice.note_omemo2_devices(bob.own_jid(), &[bob.device_id()]).await.expect("notes");
    assert_eq!(alice.omemo2_devices(bob.own_jid()).await.expect("lists"), vec![bob.device_id()]);
    match alice.encrypt_message(&only_0_3, b"x", b"x", &directory).await {
        Err(OmemoError::NoUsableDevices { skipped, .. }) => {
            assert_eq!(skipped.len(), 1);
            assert_eq!(skipped[0].reason, SkipReason::SpeaksOmemo2);
        }
        other => panic!("{other:?}"),
    }
    let both = Recipients {
        v03: vec![(bob.own_jid().clone(), vec![bob.device_id()])],
        v2: vec![(bob.own_jid().clone(), vec![bob.device_id()])],
    };
    let outcome = alice.encrypt_message(&both, b"x", b"x", &directory).await.expect("encrypts");
    assert!(outcome.v03.is_none() && outcome.v2.is_some());
}

#[tokio::test]
async fn a_device_that_spoke_omemo_2_is_not_heard_in_0_3() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    // Before it speaks OMEMO 2, a device's OMEMO 0.3 is fine (and archived messages from
    // before an upgrade still read).
    let before = send(&alice, &[&bob], &[], "before", &directory).await;
    assert_eq!(read(&bob, &alice, &before).await, "before");
    assert_eq!(read_v2(&bob, &alice, &send_v2(&alice, &[&bob], &[], "2", &directory).await).await, "2");
    let after = send(&alice, &[&bob], &[], "downgraded", &directory).await;
    assert!(matches!(bob.decrypt(alice.own_jid(), &after).await, Err(OmemoError::Downgrade { .. })));
    // Bob answers it in OMEMO 2 only, whatever lists say.
    let only_0_3 = Recipients { v03: vec![(alice.own_jid().clone(), vec![alice.device_id()])], v2: Vec::new() };
    assert!(matches!(
        bob.encrypt_message(&only_0_3, b"x", b"x", &directory).await,
        Err(OmemoError::NoUsableDevices { .. })
    ));
}
