//! Blind Trust Before Verification, verification, distrust and identity changes.

mod common;

use common::{Directory, device, key_for, read, send};
use xenia_omemo::{Omemo, OmemoError, SkipReason, Trust};

async fn trust_of(viewer: &Omemo, device: &Omemo) -> Option<Trust> {
    viewer
        .devices(device.own_jid())
        .await
        .expect("lists")
        .into_iter()
        .find(|info| info.device_id == device.device_id())
        .map(|info| info.trust)
}

fn to(device: &Omemo) -> (xenia_omemo::BareJid, Vec<u32>) {
    (device.own_jid().clone(), vec![device.device_id()])
}

#[tokio::test]
async fn blind_trust_lasts_until_the_first_verification() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let bob_laptop = device("bob@example.net", &directory).await;
    send(&alice, &[&bob, &bob_laptop], &[], "hello", &directory).await;
    assert_eq!(trust_of(&alice, &bob).await, Some(Trust::BlindlyTrusted));
    assert_eq!(trust_of(&alice, &bob_laptop).await, Some(Trust::BlindlyTrusted));

    let bob_fingerprint = bob.own_fingerprint().await.expect("fingerprint");
    alice.verify_device(bob.own_jid(), bob.device_id(), &bob_fingerprint).await.expect("verifies");
    assert_eq!(trust_of(&alice, &bob).await, Some(Trust::Verified));
    assert_eq!(
        trust_of(&alice, &bob_laptop).await,
        Some(Trust::BlindlyTrusted),
        "devices trusted before the verification stay trusted"
    );

    let bob_tablet = device("bob@example.net", &directory).await;
    let outcome = alice
        .encrypt(
            &[(bob.own_jid().clone(), vec![bob.device_id(), bob_laptop.device_id(), bob_tablet.device_id()])],
            &[],
            b"after verification",
            &directory,
        )
        .await
        .expect("encrypts for the trusted devices");
    let tablet_fingerprint = bob_tablet.own_fingerprint().await.expect("fingerprint");
    let undecided: Vec<_> = outcome.undecided().collect();
    assert_eq!(undecided.len(), 1);
    assert_eq!(undecided[0].0.device_id, bob_tablet.device_id());
    assert_eq!(*undecided[0].1, tablet_fingerprint);
    assert_eq!(key_for(&outcome.encrypted, &bob_tablet), None);
    assert!(matches!(bob_tablet.decrypt(alice.own_jid(), &outcome.encrypted).await, Err(OmemoError::NotForThisDevice)));
    assert_eq!(trust_of(&alice, &bob_tablet).await, Some(Trust::Undecided));

    alice.trust_device(bob.own_jid(), bob_tablet.device_id()).await.expect("accepts");
    let message = send(&alice, &[&bob_tablet], &[], "welcome", &directory).await;
    assert_eq!(read(&bob_tablet, &alice, &message).await, "welcome");
}

#[tokio::test]
async fn a_new_device_that_writes_first_is_undecided_after_a_verification() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    send(&alice, &[&bob], &[], "hello", &directory).await;
    let fingerprint = bob.own_fingerprint().await.expect("fingerprint");
    alice.verify_device(bob.own_jid(), bob.device_id(), &fingerprint).await.expect("verifies");

    let bob_tablet = device("bob@example.net", &directory).await;
    let message = send(&bob_tablet, &[&alice], &[], "it's me, new phone", &directory).await;
    let received = alice.decrypt(bob.own_jid(), &message).await.expect("still decrypts");
    assert_eq!(received.trust, Trust::Undecided);
    assert_eq!(received.plaintext.as_deref(), Some(&b"it's me, new phone"[..]));
}

#[tokio::test]
async fn verification_needs_the_right_fingerprint() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let mallory = device("mallory@example.com", &directory).await;
    send(&alice, &[&bob], &[], "hello", &directory).await;

    let wrong = mallory.own_fingerprint().await.expect("fingerprint");
    assert!(matches!(
        alice.verify_device(bob.own_jid(), bob.device_id(), &wrong).await,
        Err(OmemoError::FingerprintMismatch { .. })
    ));
    assert_eq!(trust_of(&alice, &bob).await, Some(Trust::BlindlyTrusted));
    assert!(matches!(
        alice.trust_device(bob.own_jid(), 4242).await,
        Err(OmemoError::UnknownDevice { device_id: 4242, .. })
    ));
}

#[tokio::test]
async fn distrusted_devices_never_get_a_key() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let bob_laptop = device("bob@example.net", &directory).await;
    send(&alice, &[&bob, &bob_laptop], &[], "hello", &directory).await;

    alice.distrust_device(bob.own_jid(), bob_laptop.device_id()).await.expect("distrusts");
    let fetches = directory.fetches();
    let outcome = alice
        .encrypt(
            &[(bob.own_jid().clone(), vec![bob.device_id(), bob_laptop.device_id()])],
            &[],
            b"only for the phone",
            &directory,
        )
        .await
        .expect("encrypts");
    assert_eq!(directory.fetches(), fetches);
    assert_eq!(key_for(&outcome.encrypted, &bob_laptop), None);
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(outcome.skipped[0].reason, SkipReason::Distrusted);
    assert_eq!(read(&bob, &alice, &outcome.encrypted).await, "only for the phone");

    alice.distrust_device(bob.own_jid(), bob.device_id()).await.expect("distrusts");
    let error = alice.encrypt(&[to(&bob)], &[], b"nobody left", &directory).await.expect_err("nothing to encrypt for");
    match error {
        OmemoError::NoUsableDevices { jid, skipped } => {
            assert_eq!(&jid, bob.own_jid());
            assert_eq!(skipped.len(), 1);
            assert_eq!(skipped[0].reason, SkipReason::Distrusted);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn undecided_devices_are_listed_even_when_the_message_cannot_be_sent() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    send(&alice, &[&bob], &[], "hello", &directory).await;
    let fingerprint = bob.own_fingerprint().await.expect("fingerprint");
    alice.verify_device(bob.own_jid(), bob.device_id(), &fingerprint).await.expect("verifies");
    alice.distrust_device(bob.own_jid(), bob.device_id()).await.expect("distrusts");

    let bob_new_phone = device("bob@example.net", &directory).await;
    let error =
        alice.encrypt(&[to(&bob_new_phone)], &[], b"hi", &directory).await.expect_err("only an undecided device");
    assert!(matches!(error, OmemoError::NoUsableDevices { .. }));
    assert_eq!(trust_of(&alice, &bob_new_phone).await, Some(Trust::Undecided));
}

#[tokio::test]
async fn a_device_presenting_a_new_identity_key_is_refused() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let bob_laptop = device("bob@example.net", &directory).await;
    read(&bob, &alice, &send(&alice, &[&bob, &bob_laptop], &[], "hello", &directory).await).await;

    // Someone publishes a bundle with another identity under the laptop's device id.
    let mallory = device("mallory@example.com", &directory).await;
    let forged = mallory.own_bundle().await.expect("bundle");
    directory.put(bob.own_jid().clone(), bob_laptop.device_id(), forged);
    alice
        .rebuild_session(bob.own_jid(), bob_laptop.device_id(), &directory)
        .await
        .expect_err("the only target is refused");
    let outcome = alice
        .encrypt(
            &[(bob.own_jid().clone(), vec![bob.device_id(), bob_laptop.device_id()])],
            &[],
            b"still safe",
            &directory,
        )
        .await
        .expect("encrypts for the genuine device");
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(outcome.skipped[0].reason, SkipReason::IdentityChanged);
    assert_eq!(key_for(&outcome.encrypted, &bob_laptop), None);
}

#[tokio::test]
async fn a_prekey_message_with_a_different_identity_for_a_known_device_is_refused() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read(&bob, &alice, &send(&alice, &[&bob], &[], "hello", &directory).await).await;

    // Mallory claims to be Alice's device: same jid, same device id, own keys.
    let mallory = device("alice@example.org", &directory).await;
    let mut forged = send(&mallory, &[&bob], &[], "trust me", &directory).await;
    forged.header.sid = alice.device_id();
    assert!(matches!(bob.decrypt(alice.own_jid(), &forged).await, Err(OmemoError::IdentityChanged { .. })));
}
