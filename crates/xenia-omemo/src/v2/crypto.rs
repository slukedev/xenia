//! OMEMO 2's symmetric crypto (XEP-0384 §4.4 and §4.5): HKDF-SHA-256, and AES-256-CBC with
//! an HMAC-SHA-256 tag truncated to 16 bytes, for both the payload and each device's key.

use aes::Aes256;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::error::{OmemoError, Result};

pub(crate) const TAG_LEN: usize = 16;
pub(crate) const PAYLOAD_KEY_LEN: usize = 32;
/// The key material a device's key element carries: the payload key and the payload's tag.
pub(crate) const KEY_MATERIAL_LEN: usize = PAYLOAD_KEY_LEN + TAG_LEN;

pub(crate) const INFO_PAYLOAD: &[u8] = b"OMEMO Payload";
pub(crate) const INFO_MESSAGE_KEY: &[u8] = b"OMEMO Message Key Material";
pub(crate) const INFO_ROOT_CHAIN: &[u8] = b"OMEMO Root Chain";
pub(crate) const INFO_X3DH: &[u8] = b"OMEMO X3DH";

type HmacSha256 = Hmac<Sha256>;

pub(crate) fn hkdf<const N: usize>(salt: &[u8], ikm: &[u8], info: &[u8]) -> Zeroizing<[u8; N]> {
    let mut okm = Zeroizing::new([0u8; N]);
    // Lengths here are at most 80 bytes, far below HKDF-SHA-256's 8160.
    Hkdf::<Sha256>::new(Some(salt), ikm).expand(info, okm.as_mut()).expect("HKDF output length");
    okm
}

pub(crate) fn hmac(key: &[u8], parts: &[&[u8]]) -> Zeroizing<[u8; 32]> {
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    for part in parts {
        mac.update(part);
    }
    Zeroizing::new(mac.finalize().into_bytes().into())
}

fn verify_tag(key: &[u8], parts: &[&[u8]], tag: &[u8]) -> bool {
    if tag.len() != TAG_LEN {
        return false;
    }
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    for part in parts {
        mac.update(part);
    }
    mac.verify_truncated_left(tag).is_ok()
}

/// The encryption key, authentication key and IV derived from a key with HKDF (salt of 32
/// zero bytes), as the payload and the Double Ratchet's messages both do.
struct Keys {
    material: Zeroizing<[u8; 80]>,
}

impl Keys {
    fn derive(key: &[u8], info: &[u8]) -> Self {
        Self { material: hkdf::<80>(&[0u8; 32], key, info) }
    }

    fn encryption(&self) -> &[u8] {
        &self.material[..32]
    }

    fn authentication(&self) -> &[u8] {
        &self.material[32..64]
    }

    fn iv(&self) -> &[u8] {
        &self.material[64..]
    }

    fn encrypt(&self, plaintext: &[u8]) -> Vec<u8> {
        cbc::Encryptor::<Aes256>::new_from_slices(self.encryption(), self.iv())
            .expect("AES-256-CBC key and IV lengths")
            .encrypt_padded_vec::<Pkcs7>(plaintext)
    }

    fn decrypt(&self, ciphertext: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        cbc::Decryptor::<Aes256>::new_from_slices(self.encryption(), self.iv())
            .expect("AES-256-CBC key and IV lengths")
            .decrypt_padded_vec::<Pkcs7>(ciphertext)
            .ok()
            .map(Zeroizing::new)
    }
}

/// Encrypts a message payload under `key`; returns the ciphertext and its tag.
pub(crate) fn seal_payload(key: &[u8; PAYLOAD_KEY_LEN], plaintext: &[u8]) -> (Vec<u8>, [u8; TAG_LEN]) {
    let keys = Keys::derive(key, INFO_PAYLOAD);
    let ciphertext = keys.encrypt(plaintext);
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&hmac(keys.authentication(), &[&ciphertext])[..TAG_LEN]);
    (ciphertext, tag)
}

/// Checks and decrypts a payload with the key material from the sender's key element.
pub(crate) fn open_payload(key_material: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if key_material.len() != KEY_MATERIAL_LEN {
        return Err(OmemoError::Malformed("key material length"));
    }
    let (key, tag) = key_material.split_at(PAYLOAD_KEY_LEN);
    let keys = Keys::derive(key, INFO_PAYLOAD);
    if !verify_tag(keys.authentication(), &[ciphertext], tag) {
        return Err(OmemoError::PayloadAuthentication);
    }
    keys.decrypt(ciphertext).ok_or(OmemoError::PayloadAuthentication)
}

/// The Double Ratchet's AEAD: encrypts `plaintext` under a message key into an
/// `OMEMOMessage`'s ciphertext. The tag over `associated_data || OMEMOMessage` is made by
/// [`message_tag`] once the message is encoded.
pub(crate) fn encrypt_message(message_key: &[u8], plaintext: &[u8]) -> Vec<u8> {
    Keys::derive(message_key, INFO_MESSAGE_KEY).encrypt(plaintext)
}

pub(crate) fn message_tag(message_key: &[u8], associated_data: &[u8], message: &[u8]) -> [u8; TAG_LEN] {
    let keys = Keys::derive(message_key, INFO_MESSAGE_KEY);
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&hmac(keys.authentication(), &[associated_data, message])[..TAG_LEN]);
    tag
}

/// Checks an `OMEMOAuthenticatedMessage`'s tag, then decrypts its ciphertext.
pub(crate) fn decrypt_message(
    message_key: &[u8],
    associated_data: &[u8],
    message: &[u8],
    tag: &[u8],
    ciphertext: &[u8],
) -> Option<Zeroizing<Vec<u8>>> {
    let keys = Keys::derive(message_key, INFO_MESSAGE_KEY);
    if !verify_tag(keys.authentication(), &[associated_data, message], tag) {
        return None;
    }
    keys.decrypt(ciphertext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()
    }

    // python-twomemo 2.1.0's `Twomemo.encrypt_plaintext` with the key fixed to 00..1f
    // (tests/vectors/make_vectors.py).
    const PAYLOAD_KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    #[test]
    fn payload_matches_python_twomemo() {
        let key: [u8; 32] = hex(PAYLOAD_KEY).try_into().expect("32 bytes");
        let plaintext = hex(vectors::PAYLOAD_PLAINTEXT_HEX);
        let (ciphertext, tag) = seal_payload(&key, &plaintext);
        assert_eq!(ciphertext, hex(vectors::PAYLOAD_CIPHERTEXT));
        assert_eq!(tag.to_vec(), hex(vectors::PAYLOAD_TAG));
        let mut material = key.to_vec();
        material.extend_from_slice(&tag);
        assert_eq!(open_payload(&material, &ciphertext).expect("opens").as_slice(), plaintext.as_slice());
    }

    #[test]
    fn a_flipped_bit_or_wrong_tag_fails_authentication() {
        let key = [7u8; 32];
        let (mut ciphertext, tag) = seal_payload(&key, b"hello");
        let mut material = key.to_vec();
        material.extend_from_slice(&tag);
        ciphertext[0] ^= 1;
        assert!(matches!(open_payload(&material, &ciphertext), Err(OmemoError::PayloadAuthentication)));
        assert!(matches!(open_payload(&material[..40], &ciphertext), Err(OmemoError::Malformed(_))));
    }

    mod vectors {
        include!("../../tests/vectors/payload.rs");
    }
}
