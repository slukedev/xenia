//! Prekey and signed prekey lifecycle.

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use common::{Directory, device, device_with, read, send};
use xenia_omemo::{Bundle, OmemoConfig, OmemoError, Version};

fn prekey_ids(bundle: &Bundle) -> BTreeSet<u32> {
    bundle.prekeys.as_ref().map(|list| list.keys.iter().map(|key| key.pre_key_id).collect()).unwrap_or_default()
}

fn signed_prekey_id(bundle: &Bundle) -> Option<u32> {
    bundle.signed_pre_key_public.as_ref().and_then(|key| key.signed_pre_key_id)
}

fn cheap_config() -> OmemoConfig {
    let mut config = OmemoConfig::default();
    config.prekey_count = 1;
    config.prekey_refill_threshold = 1;
    config
}

#[tokio::test]
async fn one_time_prekeys_are_refilled_to_100_once_fewer_than_25_remain() {
    let directory = Directory::default();
    let bob = device("bob@example.net", &directory).await;
    let original = prekey_ids(&bob.own_bundle().await.expect("bundle"));
    assert_eq!(original.len(), 100);

    for sent in 1..=76 {
        let alice = device_with(&format!("alice{sent}@example.org"), &directory, cheap_config()).await;
        let message = send(&alice, &[&bob], &[], "hello", &directory).await;
        let received = bob.decrypt(alice.own_jid(), &message).await.expect("decrypts");
        assert!(received.republish_bundle);
        directory.publish(&bob).await;

        let current = prekey_ids(&bob.own_bundle().await.expect("bundle"));
        match sent {
            75 => assert_eq!(current.len(), 25, "25 left is not yet below the threshold"),
            76 => {
                assert_eq!(current.len(), 100, "refilled once 24 were left");
                let kept: BTreeSet<u32> = current.intersection(&original).copied().collect();
                assert_eq!(kept.len(), 24, "the 24 unused originals stay, the rest is new");
            }
            _ => assert_eq!(current.len(), 100 - sent),
        }
    }
}

#[tokio::test]
async fn a_used_prekey_is_kept_until_the_senders_session_is_confirmed() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    // A bundle cached by Alice's server offering a single prekey, so every session
    // Alice builds from it uses that same prekey.
    let mut cached = bob.own_bundle().await.expect("bundle");
    if let Some(list) = cached.prekeys.as_mut() {
        list.keys.truncate(1);
    }
    directory.put(bob.own_jid().clone(), bob.device_id(), cached);

    read(&bob, &alice, &send(&alice, &[&bob], &[], "first session", &directory).await).await;

    // Alice loses her session before Bob replies and builds a new one from the same
    // bundle: Bob still has the prekey.
    let repair = alice
        .rebuild_session(bob.own_jid(), bob.device_id(), &directory)
        .await
        .expect("rebuilds")
        .expect("not in cooldown");
    let received = bob.decrypt(alice.own_jid(), &repair.encrypted).await.expect("the prekey was kept");
    assert!(received.new_session);

    // Once Bob replies and Alice answers on the session, the prekey is deleted.
    read(&alice, &bob, &send(&bob, &[&alice], &[], "reply", &directory).await).await;
    read(&bob, &alice, &send(&alice, &[&bob], &[], "confirmed", &directory).await).await;

    // Another device of Alice's still has only the cached bundle.
    let latecomer = device("alice@example.org", &directory).await;
    let stale = latecomer
        .encrypt(&[(bob.own_jid().clone(), vec![bob.device_id()])], &[], b"too late", &directory)
        .await
        .expect("encrypts with the stale bundle");
    assert!(matches!(bob.decrypt(latecomer.own_jid(), &stale.encrypted).await, Err(OmemoError::BrokenSession { .. })));
}

#[tokio::test]
async fn a_message_built_on_the_previous_signed_prekey_still_decrypts() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let before = signed_prekey_id(&bob.own_bundle().await.expect("bundle"));

    let in_flight = send(&alice, &[&bob], &[], "sent before the rotation", &directory).await;
    bob.rotate_signed_prekey().await.expect("rotates");
    directory.publish(&bob).await;
    let after = signed_prekey_id(&bob.own_bundle().await.expect("bundle"));
    assert_ne!(before, after);
    assert!(bob.maintain().await.expect("maintains").is_empty(), "nothing else is due");

    assert_eq!(read(&bob, &alice, &in_flight).await, "sent before the rotation");
    let carol = device("carol@example.com", &directory).await;
    assert_eq!(
        read(&bob, &carol, &send(&carol, &[&bob], &[], "on the new key", &directory).await).await,
        "on the new key"
    );
}

#[tokio::test]
async fn a_signed_prekey_past_its_grace_period_is_gone() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let mut config = OmemoConfig::default();
    config.signed_prekey_grace = Duration::ZERO;
    let bob = device_with("bob@example.net", &directory, config).await;

    let in_flight = send(&alice, &[&bob], &[], "too slow", &directory).await;
    bob.rotate_signed_prekey().await.expect("rotates");
    bob.maintain().await.expect("maintains");
    assert!(matches!(bob.decrypt(alice.own_jid(), &in_flight).await, Err(OmemoError::BrokenSession { .. })));
}

#[tokio::test]
async fn maintenance_rotates_the_signed_prekey_when_it_is_due() {
    let directory = Directory::default();
    let mut config = OmemoConfig::default();
    config.signed_prekey_rotation = Duration::ZERO;
    let bob = device_with("bob@example.net", &directory, config).await;
    let before = signed_prekey_id(&bob.own_bundle().await.expect("bundle"));
    assert_eq!(bob.maintain().await.expect("maintains"), vec![Version::V03, Version::V2]);
    let after = signed_prekey_id(&bob.own_bundle().await.expect("bundle"));
    assert_ne!(before, after);
}
