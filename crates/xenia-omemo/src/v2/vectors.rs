//! OMEMO 2 against vectors made with python-twomemo 2.1.0, Gajim's implementation
//! (`tests/vectors/make_vectors.py`): the same keys and randomness must give the same
//! bytes, and what python-twomemo sent must decrypt here.

use libsignal_protocol::{IdentityKey, IdentityKeyPair, PrivateKey};
use rand::TryRngCore;
use rand::rngs::OsRng;
use zeroize::Zeroizing;

use super::keys::{OwnIdentity, RemoteIdentity, public_of};
use super::proto::OmemoKeyExchange;
use super::session::{Incoming, KeyExchange, Session};
use super::x3dh;
use prost::Message;

mod python {
    include!("../../tests/vectors/session.rs");
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()
}

fn key(text: &str) -> [u8; 32] {
    hex(text).try_into().expect("32 bytes")
}

fn identity(private: &str) -> (IdentityKeyPair, OwnIdentity) {
    let private = PrivateKey::deserialize(&hex(private)).expect("private key");
    let pair = IdentityKeyPair::new(IdentityKey::new(private.public_key().expect("public key")), private);
    let own = OwnIdentity::new(&pair).expect("own identity");
    (pair, own)
}

fn exchange() -> KeyExchange {
    KeyExchange {
        pk_id: python::BOB_PREKEY_ID,
        spk_id: python::BOB_SIGNED_PREKEY_ID,
        ik: key(python::ALICE_IDENTITY_ED25519),
        ek: key(python::ALICE_EPHEMERAL),
    }
}

#[test]
fn identity_keys_match_python_xeddsa() {
    assert_eq!(identity(python::ALICE_IDENTITY_PRIVATE).1.ed25519, key(python::ALICE_IDENTITY_ED25519));
    assert_eq!(identity(python::BOB_IDENTITY_PRIVATE).1.ed25519, key(python::BOB_IDENTITY_ED25519));
}

#[test]
fn python_signed_prekey_signatures_verify() {
    let bob = RemoteIdentity::parse(&hex(python::BOB_IDENTITY_ED25519)).expect("valid key");
    let signature = hex(python::BOB_SIGNED_PREKEY_SIGNATURE);
    assert!(bob.verify(&hex(python::BOB_SIGNED_PREKEY), &signature));
    assert!(!bob.verify(&hex(python::BOB_PREKEY), &signature));
}

#[test]
fn the_initiator_makes_python_twomemos_exact_bytes() {
    let (_, alice) = identity(python::ALICE_IDENTITY_PRIVATE);
    let bob = RemoteIdentity::parse(&hex(python::BOB_IDENTITY_ED25519)).expect("valid key");
    let ephemeral = key(python::ALICE_EPHEMERAL_PRIVATE);
    assert_eq!(public_of(&ephemeral), key(python::ALICE_EPHEMERAL));
    let agreement = x3dh::initiate(&alice, &bob, &key(python::BOB_SIGNED_PREKEY), &key(python::BOB_PREKEY), &ephemeral)
        .expect("agrees");
    assert_eq!(*agreement.shared_secret, key(python::SHARED_SECRET));
    assert_eq!(agreement.associated_data.to_vec(), hex(python::ASSOCIATED_DATA));

    let mut session = Session::initiate_with(
        &agreement.shared_secret,
        agreement.associated_data,
        &key(python::BOB_SIGNED_PREKEY),
        exchange(),
        Zeroizing::new(key(python::ALICE_RATCHET_PRIVATE)),
    )
    .expect("initiates");
    let (kex, first) = session.encrypt_key(&hex(python::KEY_MATERIAL)).expect("encrypts");
    assert!(kex);
    assert_eq!(first, hex(python::KEY_EXCHANGE));
    let (kex, second) = session.encrypt_key(&hex(python::SECOND_KEY_MATERIAL)).expect("encrypts");
    assert!(kex, "the exchange is repeated until Bob answers");
    let second = OmemoKeyExchange::decode(second.as_slice()).expect("a key exchange").message.encode_to_vec();
    assert_eq!(second, hex(python::SECOND_MESSAGE));

    let reply = Incoming::parse(&hex(python::REPLY_MESSAGE)).expect("parses");
    let material = session.decrypt(&reply, &mut OsRng.unwrap_err()).expect("decrypts python's reply");
    assert_eq!(material.as_slice(), hex(python::REPLY_KEY_MATERIAL).as_slice());
    assert!(!session.needs_key_exchange(), "the reply confirmed the session");
}

#[test]
fn the_responder_reads_python_twomemos_key_exchange() {
    let (_, bob) = identity(python::BOB_IDENTITY_PRIVATE);
    let exchange_bytes = hex(python::KEY_EXCHANGE);
    let received = OmemoKeyExchange::decode(exchange_bytes.as_slice()).expect("parses");
    assert_eq!((received.pk_id, received.spk_id), (python::BOB_PREKEY_ID, python::BOB_SIGNED_PREKEY_ID));
    let alice = RemoteIdentity::parse(&received.ik).expect("valid key");
    let agreement = x3dh::respond(
        &bob,
        &key(python::BOB_SIGNED_PREKEY_PRIVATE),
        &key(python::BOB_PREKEY_PRIVATE),
        &alice,
        &key(python::ALICE_EPHEMERAL),
    )
    .expect("agrees");
    assert_eq!(*agreement.shared_secret, key(python::SHARED_SECRET));

    let first = Incoming::from_message(received.message).expect("parses");
    let mut rng = OsRng.unwrap_err();
    let (mut session, material) = Session::respond(
        &agreement.shared_secret,
        agreement.associated_data,
        &key(python::BOB_SIGNED_PREKEY_PRIVATE),
        exchange(),
        &first,
        &mut rng,
    )
    .expect("responds");
    assert_eq!(material.as_slice(), hex(python::KEY_MATERIAL).as_slice());
    let second = Incoming::parse(&hex(python::SECOND_MESSAGE)).expect("parses");
    let material = session.decrypt(&second, &mut rng).expect("decrypts");
    assert_eq!(material.as_slice(), hex(python::SECOND_KEY_MATERIAL).as_slice());
}
