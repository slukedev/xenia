//! OMEMO 2 (XEP-0384 version 0.8 and later, namespace `urn:xmpp:omemo:2`).
//!
//! libsignal's ratchet hardcodes Signal's KDF labels, MAC length and layout, key encodings
//! and protobufs, so OMEMO 2's wire format cannot be had from it without forking its
//! session code. Its X3DH and Double Ratchet are therefore written here from RustCrypto
//! primitives (X25519, Ed25519, HKDF, HMAC-SHA-256, AES-256-CBC) as OMEMO 2 specifies them,
//! step for step after python-twomemo, Gajim's implementation, and checked against vectors
//! made with it (`tests/vectors/`). libsignal still provides the identity key pair and the
//! XEdDSA signatures: see [`keys`].

mod crypto;
mod elements;
mod engine;
pub(crate) mod keys;
mod proto;
mod session;
#[cfg(test)]
mod vectors;
mod x3dh;

use rand::{CryptoRng, Rng};
use xmpp_parsers::jid::BareJid;
use zeroize::Zeroizing;

pub(crate) use elements::attr_name;
pub use elements::{BUNDLES_NODE, Bundle, DEVICES_NODE, DeviceList, Encrypted, Key, Keys, NS};

/// The key material for every device's key element, and the encrypted payload.
pub(crate) type Sealed = (Zeroizing<Vec<u8>>, Option<Vec<u8>>);

/// Seals a payload for OMEMO 2: the key material every device's key element carries
/// (payload key and tag), and the encrypted payload. Without a payload the message is an
/// empty OMEMO message, whose key material is 32 zero bytes (XEP-0384 §6.2).
pub(crate) fn seal<R: Rng + CryptoRng>(plaintext: Option<&[u8]>, rng: &mut R) -> Sealed {
    let Some(plaintext) = plaintext else {
        return (Zeroizing::new(vec![0u8; crypto::PAYLOAD_KEY_LEN]), None);
    };
    let mut key = Zeroizing::new([0u8; crypto::PAYLOAD_KEY_LEN]);
    rng.fill_bytes(key.as_mut());
    let (ciphertext, tag) = crypto::seal_payload(&key, plaintext);
    let mut material = Zeroizing::new(Vec::with_capacity(crypto::KEY_MATERIAL_LEN));
    material.extend_from_slice(key.as_ref());
    material.extend_from_slice(&tag);
    (material, Some(ciphertext))
}

pub(crate) fn push_key(groups: &mut Vec<Keys>, jid: &BareJid, key: Key) {
    match groups.iter_mut().find(|group| group.jid == *jid) {
        Some(group) => group.keys.push(key),
        None => groups.push(Keys { jid: jid.clone(), keys: vec![key] }),
    }
}
