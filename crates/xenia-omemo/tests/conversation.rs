//! Sessions between devices: first contact, replies, ordering, persistence.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use common::{Directory, device, jid, key_for, read, send};
use xenia_omemo::{Omemo, OmemoError, Trust};

#[tokio::test]
async fn first_message_is_a_prekey_message_and_the_reply_completes_the_session() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let alice_phone = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let bob_laptop = device("bob@example.net", &directory).await;

    let first = send(&alice, &[&bob, &bob_laptop], &[&alice_phone], "hi bob", &directory).await;
    assert_eq!(key_for(&first, &bob), Some(true));
    assert_eq!(key_for(&first, &bob_laptop), Some(true));
    assert_eq!(key_for(&first, &alice_phone), Some(true));
    assert_eq!(key_for(&first, &alice), None, "never encrypts for itself");

    let received = bob.decrypt(alice.own_jid(), &first).await.expect("decrypts");
    assert_eq!(received.plaintext.as_deref(), Some(&b"hi bob"[..]));
    assert!(received.new_session);
    assert!(received.republish_bundle);
    assert_eq!(received.sender_device, alice.device_id());
    assert_eq!(received.fingerprint, alice.own_fingerprint().await.expect("fingerprint"));
    assert_eq!(received.trust, Trust::BlindlyTrusted);
    assert_eq!(read(&bob_laptop, &alice, &first).await, "hi bob");
    assert_eq!(read(&alice_phone, &alice, &first).await, "hi bob");

    let reply = send(&bob, &[&alice], &[], "hi alice", &directory).await;
    assert_eq!(key_for(&reply, &alice), Some(false), "bob answers on the session alice built");
    let received = alice.decrypt(bob.own_jid(), &reply).await.expect("decrypts");
    assert_eq!(received.plaintext.as_deref(), Some(&b"hi alice"[..]));
    assert!(!received.new_session);
    assert!(!received.republish_bundle);

    let second = send(&alice, &[&bob], &[], "acknowledged", &directory).await;
    assert_eq!(key_for(&second, &bob), Some(false), "the reply acknowledged the session");
    assert_eq!(read(&bob, &alice, &second).await, "acknowledged");
}

#[tokio::test]
async fn sessions_are_reused_instead_of_fetching_bundles_again() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;

    let first = send(&alice, &[&bob], &[], "one", &directory).await;
    read(&bob, &alice, &first).await;
    let fetches = directory.fetches();
    send(&alice, &[&bob], &[], "two", &directory).await;
    assert_eq!(directory.fetches(), fetches);
}

#[tokio::test]
async fn a_device_added_later_gets_a_session_of_its_own() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read(&bob, &alice, &send(&alice, &[&bob], &[], "before", &directory).await).await;

    let bob_tablet = device("bob@example.net", &directory).await;
    let fetches = directory.fetches();
    let message = send(&alice, &[&bob, &bob_tablet], &[], "after", &directory).await;
    assert_eq!(directory.fetches(), fetches + 1, "only the new device's bundle");
    assert_eq!(key_for(&message, &bob), Some(true), "bob has not replied yet");
    assert_eq!(key_for(&message, &bob_tablet), Some(true));
    assert_eq!(read(&bob, &alice, &message).await, "after");
    assert_eq!(read(&bob_tablet, &alice, &message).await, "after");

    let devices = alice.devices(bob.own_jid()).await.expect("lists");
    let ids: BTreeSet<u32> = devices.iter().map(|device| device.device_id).collect();
    assert_eq!(ids, BTreeSet::from([bob.device_id(), bob_tablet.device_id()]));
    assert!(devices.iter().all(|device| device.trust == Trust::BlindlyTrusted && device.has_session));
}

#[tokio::test]
async fn messages_delivered_out_of_order_all_decrypt() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read(&bob, &alice, &send(&alice, &[&bob], &[], "hello", &directory).await).await;
    read(&alice, &bob, &send(&bob, &[&alice], &[], "hello back", &directory).await).await;

    let mut messages = Vec::new();
    for index in 0..6 {
        messages.push(send(&alice, &[&bob], &[], &format!("message {index}"), &directory).await);
    }
    for index in [5, 0, 3, 1, 4, 2] {
        assert_eq!(read(&bob, &alice, &messages[index]).await, format!("message {index}"));
    }
}

#[tokio::test]
async fn a_message_decrypts_only_once() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;

    let first = send(&alice, &[&bob], &[], "prekey message", &directory).await;
    read(&bob, &alice, &first).await;
    assert!(matches!(bob.decrypt(alice.own_jid(), &first).await, Err(OmemoError::Duplicate)));

    read(&alice, &bob, &send(&bob, &[&alice], &[], "reply", &directory).await).await;
    let normal = send(&alice, &[&bob], &[], "normal message", &directory).await;
    read(&bob, &alice, &normal).await;
    assert!(matches!(bob.decrypt(alice.own_jid(), &normal).await, Err(OmemoError::Duplicate)));
    assert_eq!(read(&bob, &alice, &send(&alice, &[&bob], &[], "still fine", &directory).await).await, "still fine");
}

#[tokio::test]
async fn a_conversation_survives_reopening_the_store_from_disk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob_path = dir.path().join("bob.sqlite3");
    let bob = Omemo::open(bob_path.as_path(), jid("bob@example.net")).await.expect("opens");
    directory.publish(&bob).await;
    let (bob_device, bob_fingerprint) = (bob.device_id(), bob.own_fingerprint().await.expect("fp"));

    read(&bob, &alice, &send(&alice, &[&bob], &[], "one", &directory).await).await;
    read(&alice, &bob, &send(&bob, &[&alice], &[], "two", &directory).await).await;
    let in_flight = send(&alice, &[&bob], &[], "three", &directory).await;
    bob.close().await.expect("closes");

    let bob = Omemo::open(bob_path.as_path(), jid("bob@example.net")).await.expect("reopens");
    assert_eq!(bob.device_id(), bob_device);
    assert_eq!(bob.own_fingerprint().await.expect("fp"), bob_fingerprint);
    assert_eq!(read(&bob, &alice, &in_flight).await, "three");
    assert!(matches!(bob.decrypt(alice.own_jid(), &in_flight).await, Err(OmemoError::Duplicate)));
    assert_eq!(read(&alice, &bob, &send(&bob, &[&alice], &[], "four", &directory).await).await, "four");
}

#[tokio::test]
async fn a_closed_engine_reports_closed_to_other_handles() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let other_handle = alice.clone();
    alice.close().await.expect("closes");
    assert!(matches!(other_handle.own_bundle().await, Err(OmemoError::Closed)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_sends_from_one_handle_are_all_readable() {
    let directory = Arc::new(Directory::default());
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read(&bob, &alice, &send(&alice, &[&bob], &[], "hello", &directory).await).await;

    let mut tasks = Vec::new();
    for index in 0..16 {
        let (alice, bob_jid, bob_id, directory) =
            (alice.clone(), bob.own_jid().clone(), bob.device_id(), Arc::clone(&directory));
        tasks.push(tokio::spawn(async move {
            let text = format!("parallel {index}");
            let outcome = alice
                .encrypt(&[(bob_jid, vec![bob_id])], &[], text.as_bytes(), directory.as_ref())
                .await
                .expect("encrypts");
            (text, outcome.encrypted)
        }));
    }
    for task in tasks {
        let (text, encrypted) = task.await.expect("task");
        assert_eq!(read(&bob, &alice, &encrypted).await, text);
    }
}

#[tokio::test]
async fn key_transport_moves_the_session_without_a_message() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;

    let outcome = alice
        .encrypt_key_transport(&[(bob.own_jid().clone(), vec![bob.device_id()])], &[], &directory)
        .await
        .expect("encrypts");
    assert!(outcome.encrypted.payload.is_none());
    let received = bob.decrypt(alice.own_jid(), &outcome.encrypted).await.expect("decrypts");
    assert_eq!(received.plaintext, None);
    assert!(received.new_session);
    assert_eq!(
        read(&alice, &bob, &send(&bob, &[&alice], &[], "after transport", &directory).await).await,
        "after transport"
    );
}

#[tokio::test]
async fn a_receiver_restored_from_an_old_backup_recovers_by_rebuilding() {
    let dir = tempfile::tempdir().expect("tempdir");
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob_path = dir.path().join("bob.sqlite3");
    let backup_path = dir.path().join("bob-backup.sqlite3");
    let bob = Omemo::open(bob_path.as_path(), jid("bob@example.net")).await.expect("opens");
    directory.publish(&bob).await;
    bob.close().await.expect("closes");
    std::fs::copy(&bob_path, &backup_path).expect("backs up");

    let bob = Omemo::open(bob_path.as_path(), jid("bob@example.net")).await.expect("opens");
    read(&bob, &alice, &send(&alice, &[&bob], &[], "one", &directory).await).await;
    read(&alice, &bob, &send(&bob, &[&alice], &[], "two", &directory).await).await;
    bob.close().await.expect("closes");
    // The backup predates the session; WAL files of the newer state must not leak in.
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", bob_path.display()));
    }
    std::fs::copy(&backup_path, &bob_path).expect("restores");
    let bob = Omemo::open(bob_path.as_path(), jid("bob@example.net")).await.expect("opens the restored store");

    let lost = send(&alice, &[&bob], &[], "three", &directory).await;
    let error = bob.decrypt(alice.own_jid(), &lost).await.expect_err("no session");
    assert!(
        matches!(error, OmemoError::BrokenSession { device_id, .. } if device_id == alice.device_id()),
        "{error:?}"
    );

    let repair = bob
        .rebuild_session(alice.own_jid(), alice.device_id(), &directory)
        .await
        .expect("rebuilds")
        .expect("not in cooldown");
    assert!(repair.encrypted.payload.is_none());
    assert!(
        bob.rebuild_session(alice.own_jid(), alice.device_id(), &directory).await.expect("asks").is_none(),
        "a second rebuild right away is declined"
    );
    let received = alice.decrypt(bob.own_jid(), &repair.encrypted).await.expect("alice takes the new session");
    assert!(received.new_session);
    assert_eq!(read(&bob, &alice, &send(&alice, &[&bob], &[], "four", &directory).await).await, "four");
}

#[tokio::test]
async fn own_device_list_update_adds_us_and_keeps_everyone_else() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let others =
        xenia_omemo::DeviceList { devices: vec![xenia_omemo::Device { id: 11 }, xenia_omemo::Device { id: 22 }] };
    let updated = alice.own_device_list_update(Some(&others)).expect("adds us");
    let ids: Vec<u32> = updated.devices.iter().map(|device| device.id).collect();
    assert_eq!(ids, vec![11, 22, alice.device_id()]);
    assert_eq!(alice.own_device_list_update(Some(&updated)), None);
    let fresh = alice.own_device_list_update(None).expect("creates");
    assert_eq!(fresh.devices.len(), 1);
}

// One message that failed to decrypt rebuilt the session by deleting it: every message the
// other device had already sent under it then failed too, each asking for another rebuild.
#[tokio::test]
async fn a_rebuild_keeps_reading_what_was_already_on_its_way() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read(&bob, &alice, &send(&alice, &[&bob], &[], "hello", &directory).await).await;
    read(&alice, &bob, &send(&bob, &[&alice], &[], "hi", &directory).await).await;
    let in_flight: Vec<_> = {
        let mut sent = Vec::new();
        for text in ["one", "two", "three"] {
            sent.push(send(&alice, &[&bob], &[], text, &directory).await);
        }
        sent
    };

    let repair = bob
        .rebuild_session(alice.own_jid(), alice.device_id(), &directory)
        .await
        .expect("rebuilds")
        .expect("not in cooldown");
    assert_eq!(key_for(&repair.encrypted, &alice), Some(true), "a new session, announced");
    for (message, text) in in_flight.iter().zip(["one", "two", "three"]) {
        assert_eq!(read(&bob, &alice, message).await, text);
    }
    let received = alice.decrypt(bob.own_jid(), &repair.encrypted).await.expect("alice takes the new session");
    assert!(received.new_session);
    assert_eq!(read(&bob, &alice, &send(&alice, &[&bob], &[], "after", &directory).await).await, "after");
    assert_eq!(read(&alice, &bob, &send(&bob, &[&alice], &[], "and back", &directory).await).await, "and back");
}
