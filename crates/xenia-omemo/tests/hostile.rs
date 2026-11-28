//! Messages and bundles that were tampered with, truncated or made up.

mod common;

use common::{Directory, device, read, send};
use xenia_omemo::{Encrypted, Omemo, OmemoConfig, OmemoError, SkipReason, parse_encrypted};
use xmpp_parsers::legacy_omemo::Key;
use xmpp_parsers::minidom::Element;

/// Alice and Bob with an acknowledged session, and a fresh message for Bob.
async fn established() -> (Directory, Omemo, Omemo, Encrypted) {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    read(&bob, &alice, &send(&alice, &[&bob], &[], "hello", &directory).await).await;
    read(&alice, &bob, &send(&bob, &[&alice], &[], "hello back", &directory).await).await;
    let message = send(&alice, &[&bob], &[], "the genuine text", &directory).await;
    (directory, alice, bob, message)
}

fn key_mut<'a>(encrypted: &'a mut Encrypted, device: &Omemo) -> &'a mut Key {
    encrypted.header.keys.iter_mut().find(|key| key.rid == device.device_id()).expect("a key for the device")
}

/// After every rejected forgery the genuine message must still decrypt: a failed
/// decryption may not consume the message key.
async fn assert_still_decrypts(alice: &Omemo, bob: &Omemo, genuine: &Encrypted) {
    assert_eq!(read(bob, alice, genuine).await, "the genuine text");
}

#[tokio::test]
async fn a_flipped_payload_bit_is_rejected() {
    let (_directory, alice, bob, genuine) = established().await;
    let mut forged = genuine.clone();
    forged.payload.as_mut().expect("payload").data[3] ^= 0x01;
    assert!(matches!(bob.decrypt(alice.own_jid(), &forged).await, Err(OmemoError::PayloadAuthentication)));
    assert_still_decrypts(&alice, &bob, &genuine).await;
}

#[tokio::test]
async fn a_changed_iv_is_rejected() {
    let (_directory, alice, bob, genuine) = established().await;
    let mut forged = genuine.clone();
    forged.header.iv.data[0] ^= 0x80;
    assert!(matches!(bob.decrypt(alice.own_jid(), &forged).await, Err(OmemoError::PayloadAuthentication)));
    assert_still_decrypts(&alice, &bob, &genuine).await;
}

#[tokio::test]
async fn a_truncated_payload_is_rejected() {
    let (_directory, alice, bob, genuine) = established().await;
    let mut forged = genuine.clone();
    forged.payload.as_mut().expect("payload").data.pop();
    assert!(matches!(bob.decrypt(alice.own_jid(), &forged).await, Err(OmemoError::PayloadAuthentication)));
    assert_still_decrypts(&alice, &bob, &genuine).await;
}

#[tokio::test]
async fn a_payload_swapped_into_another_messages_header_is_rejected() {
    let (directory, alice, bob, genuine) = established().await;
    let other = send(&alice, &[&bob], &[], "another text, same length", &directory).await;
    let mut forged = genuine.clone();
    forged.payload = other.payload.clone();
    assert!(matches!(bob.decrypt(alice.own_jid(), &forged).await, Err(OmemoError::PayloadAuthentication)));
    assert_still_decrypts(&alice, &bob, &genuine).await;
}

#[tokio::test]
async fn a_tampered_key_element_fails_the_signal_mac() {
    // The 16-byte GCM tag travels inside the key element, so this also covers
    // tampering with the tag: the Signal message's MAC no longer verifies.
    let (_directory, alice, bob, genuine) = established().await;
    let mut forged = genuine.clone();
    let key = key_mut(&mut forged, &bob);
    let middle = key.data.len() / 2;
    key.data[middle] ^= 0x01;
    assert!(matches!(bob.decrypt(alice.own_jid(), &forged).await, Err(OmemoError::BrokenSession { .. })));
    assert_still_decrypts(&alice, &bob, &genuine).await;
}

#[tokio::test]
async fn a_key_element_that_is_not_a_signal_message_is_malformed() {
    let (_directory, alice, bob, genuine) = established().await;
    let mut forged = genuine.clone();
    key_mut(&mut forged, &bob).data = vec![0x33, 0xff, 0x00, 0x13];
    assert!(matches!(bob.decrypt(alice.own_jid(), &forged).await, Err(OmemoError::Malformed(_))));
    assert_still_decrypts(&alice, &bob, &genuine).await;
}

#[tokio::test]
async fn a_message_from_a_device_without_a_session_reports_a_broken_session() {
    let (_directory, alice, bob, genuine) = established().await;
    let mut forged = genuine.clone();
    forged.header.sid = alice.device_id().wrapping_add(1);
    assert!(matches!(
        bob.decrypt(alice.own_jid(), &forged).await,
        Err(OmemoError::BrokenSession { device_id, .. }) if device_id == alice.device_id().wrapping_add(1)
    ));
}

#[tokio::test]
async fn a_message_claiming_to_come_from_our_own_device_is_refused() {
    let (_directory, alice, bob, genuine) = established().await;
    let mut forged = genuine;
    forged.header.sid = bob.device_id();
    assert!(matches!(bob.decrypt(bob.own_jid(), &forged).await, Err(OmemoError::Malformed(_))));
    drop(alice);
}

#[tokio::test]
async fn oversized_messages_are_refused_before_any_crypto() {
    let (_directory, alice, bob, genuine) = established().await;
    let limits = OmemoConfig::default();

    let mut too_many_keys = genuine.clone();
    let template = too_many_keys.header.keys[0].clone();
    too_many_keys.header.keys.resize(limits.max_keys_per_message + 1, template);
    assert!(matches!(bob.decrypt(alice.own_jid(), &too_many_keys).await, Err(OmemoError::TooLarge(_))));

    let mut huge_payload = genuine.clone();
    huge_payload.payload.as_mut().expect("payload").data = vec![0; limits.max_payload_bytes + 1];
    assert!(matches!(bob.decrypt(alice.own_jid(), &huge_payload).await, Err(OmemoError::TooLarge(_))));

    let mut huge_key = genuine.clone();
    key_mut(&mut huge_key, &bob).data = vec![0x33; 64 * 1024];
    assert!(matches!(bob.decrypt(alice.own_jid(), &huge_key).await, Err(OmemoError::TooLarge(_))));

    let mut short_iv = genuine.clone();
    short_iv.header.iv.data.truncate(8);
    assert!(matches!(bob.decrypt(alice.own_jid(), &short_iv).await, Err(OmemoError::Malformed(_))));
    assert_still_decrypts(&alice, &bob, &genuine).await;
}

#[tokio::test]
async fn refuses_to_encrypt_more_than_the_payload_limit() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let huge = vec![b'a'; OmemoConfig::default().max_payload_bytes + 1];
    assert!(matches!(
        alice.encrypt(&[(bob.own_jid().clone(), vec![bob.device_id()])], &[], &huge, &directory).await,
        Err(OmemoError::TooLarge(_))
    ));
}

fn element(xml: &str) -> Element {
    xml.parse().expect("well-formed XML")
}

#[test]
fn parse_encrypted_accepts_a_conversations_style_element() {
    let encrypted = parse_encrypted(
        element(
            "<encrypted xmlns='eu.siacs.conversations.axolotl'>\
               <header sid='27183'>\
                 <key prekey='true' rid='31415'>MwohBTV6dpumL1Ox</key>\
                 <key rid='12321'>MwohBVnhz9pv</key>\
                 <iv>SY/SCGPt0CnA2odB</iv>\
               </header>\
               <payload>Vas=</payload>\
             </encrypted>",
        ),
        &OmemoConfig::default(),
    )
    .expect("parses");
    assert_eq!(encrypted.header.sid, 27183);
    assert_eq!(encrypted.header.keys.len(), 2);
    assert!(encrypted.header.keys[0].prekey);
    assert!(!encrypted.header.keys[1].prekey);
}

#[test]
fn parse_encrypted_rejects_malformed_elements() {
    let config = OmemoConfig::default();
    let cases = [
        // No header.
        "<encrypted xmlns='eu.siacs.conversations.axolotl'><payload>Vas=</payload></encrypted>",
        // No IV.
        "<encrypted xmlns='eu.siacs.conversations.axolotl'><header sid='1'>\
           <key rid='2'>Mw==</key></header></encrypted>",
        // Payload is not base64.
        "<encrypted xmlns='eu.siacs.conversations.axolotl'><header sid='1'>\
           <iv>SY/SCGPt0CnA2odB</iv></header><payload>@@not base64@@</payload></encrypted>",
        // Device id is not a number.
        "<encrypted xmlns='eu.siacs.conversations.axolotl'><header sid='me'>\
           <iv>SY/SCGPt0CnA2odB</iv></header></encrypted>",
        // OMEMO 1 namespace.
        "<encrypted xmlns='urn:xmpp:omemo:2'><header sid='1'>\
           <iv>SY/SCGPt0CnA2odB</iv></header></encrypted>",
    ];
    for xml in cases {
        assert!(matches!(parse_encrypted(element(xml), &config), Err(OmemoError::Malformed(_))), "accepted {xml}");
    }
}

#[test]
fn parse_encrypted_rejects_oversized_elements() {
    let mut config = OmemoConfig::default();
    config.max_keys_per_message = 2;
    let three_keys = "<encrypted xmlns='eu.siacs.conversations.axolotl'><header sid='1'>\
        <key rid='2'>Mw==</key><key rid='3'>Mw==</key><key rid='4'>Mw==</key>\
        <iv>SY/SCGPt0CnA2odB</iv></header></encrypted>";
    assert!(matches!(parse_encrypted(element(three_keys), &config), Err(OmemoError::TooLarge(_))));
}

#[tokio::test]
async fn bad_bundles_rule_out_only_their_device() {
    let directory = Directory::default();
    let alice = device("alice@example.org", &directory).await;
    let bob = device("bob@example.net", &directory).await;
    let bob_jid = bob.own_jid().clone();
    let genuine = bob.own_bundle().await.expect("bundle");

    let mut bad_signature = genuine.clone();
    bad_signature.signed_pre_key_signature.as_mut().expect("signature").data[10] ^= 0x01;
    directory.put(bob_jid.clone(), 101, bad_signature);

    let mut short_identity = genuine.clone();
    short_identity.identity_key.as_mut().expect("identity").data.truncate(32);
    directory.put(bob_jid.clone(), 102, short_identity);

    let mut no_signed_prekey = genuine.clone();
    no_signed_prekey.signed_pre_key_public = None;
    directory.put(bob_jid.clone(), 103, no_signed_prekey);

    directory.fail(bob_jid.clone(), 104);

    let outcome = alice
        .encrypt(
            &[(bob_jid.clone(), vec![bob.device_id(), 101, 102, 103, 104, 105])],
            &[],
            b"for the real device",
            &directory,
        )
        .await
        .expect("encrypts for the genuine device");
    let reasons: Vec<(u32, &SkipReason)> =
        outcome.skipped.iter().map(|skipped| (skipped.device.device_id, &skipped.reason)).collect();
    assert!(matches!(reasons[0], (101, SkipReason::InvalidBundle(_))));
    assert!(matches!(reasons[1], (102, SkipReason::InvalidBundle(_))));
    assert!(matches!(reasons[2], (103, SkipReason::InvalidBundle(_))));
    assert!(matches!(reasons[3], (104, SkipReason::FetchFailed(_))));
    assert!(matches!(reasons[4], (105, SkipReason::BundleUnavailable)));
    assert_eq!(outcome.recipients.len(), 1);
    assert_eq!(read(&bob, &alice, &outcome.encrypted).await, "for the real device");
    let known: Vec<u32> = alice.devices(&bob_jid).await.expect("lists").iter().map(|info| info.device_id).collect();
    assert_eq!(known, vec![bob.device_id()], "nothing is stored for the bad bundles");
}
