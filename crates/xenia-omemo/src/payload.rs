//! The message payload: AES-128-GCM under a fresh key per message.
//!
//! The key and the 16-byte GCM tag travel together (32 bytes) inside each
//! recipient's Signal message, the way Conversations, Dino, Monal and Gajim do it.

use aes_gcm::aead::consts::{U12, U16};
use aes_gcm::aes::Aes128;
use aes_gcm::{AeadInOut, AesGcm, KeyInit, Nonce, Tag};
use rand::{CryptoRng, RngCore};
use zeroize::Zeroizing;

use crate::error::{OmemoError, Result};

pub(crate) const KEY_LEN: usize = 16;
pub(crate) const TAG_LEN: usize = 16;
pub(crate) const IV_LEN: usize = 12;
/// Clients from before 2018 used 16-byte IVs; they are still accepted on receipt.
pub(crate) const LEGACY_IV_LEN: usize = 16;

/// A sealed payload, ready to be put into an `<encrypted>` element.
pub(crate) struct Sealed {
    /// The 32 bytes each recipient's Signal message carries: key then tag.
    pub key_and_tag: Zeroizing<Vec<u8>>,
    pub iv: [u8; IV_LEN],
    /// `None` for a key-transport element.
    pub ciphertext: Option<Vec<u8>>,
}

/// Encrypts `plaintext`, or with `None` makes key-transport key material.
pub(crate) fn seal<R: RngCore + CryptoRng>(plaintext: Option<&[u8]>, rng: &mut R) -> Result<Sealed> {
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    rng.fill_bytes(key.as_mut());
    let mut iv = [0u8; IV_LEN];
    rng.fill_bytes(&mut iv);

    let mut key_and_tag = Zeroizing::new(Vec::with_capacity(KEY_LEN + TAG_LEN));
    key_and_tag.extend_from_slice(key.as_ref());

    let Some(plaintext) = plaintext else {
        // A key-transport element has no payload; the receiver only needs 32 bytes of
        // key material to keep the ratchet moving, so the tag half is random too.
        let mut filler = [0u8; TAG_LEN];
        rng.fill_bytes(&mut filler);
        key_and_tag.extend_from_slice(&filler);
        return Ok(Sealed { key_and_tag, iv, ciphertext: None });
    };

    let cipher = AesGcm::<Aes128, U12>::new_from_slice(key.as_ref())
        .map_err(|_| OmemoError::Protocol("AES key length".to_owned()))?;
    let mut buffer = plaintext.to_vec();
    let tag = cipher
        .encrypt_inout_detached(&Nonce::<U12>::from(iv), &[], buffer.as_mut_slice().into())
        .map_err(|_| OmemoError::TooLarge("payload"))?;
    key_and_tag.extend_from_slice(&tag);
    Ok(Sealed { key_and_tag, iv, ciphertext: Some(buffer) })
}

/// Decrypts a payload with the key material from the sender's Signal message.
///
/// `key_material` is normally key then tag (32 bytes). Clients from before 2018 sent
/// only the 16-byte key and appended the tag to the payload; that is accepted too.
pub(crate) fn open(key_material: &[u8], iv: &[u8], payload: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let (key, tag, ciphertext) = match key_material.len() {
        len if len == KEY_LEN + TAG_LEN => (&key_material[..KEY_LEN], &key_material[KEY_LEN..], payload),
        KEY_LEN => {
            let split =
                payload.len().checked_sub(TAG_LEN).ok_or(OmemoError::Malformed("payload shorter than its tag"))?;
            (key_material, &payload[split..], &payload[..split])
        }
        _ => return Err(OmemoError::Malformed("key material length")),
    };
    let tag = Tag::<U16>::try_from(tag).map_err(|_| OmemoError::Malformed("tag length"))?;
    let mut buffer = Zeroizing::new(ciphertext.to_vec());
    let outcome = match iv.len() {
        IV_LEN => decrypt_with::<AesGcm<Aes128, U12>>(key, iv, &tag, &mut buffer),
        LEGACY_IV_LEN => decrypt_with::<AesGcm<Aes128, U16>>(key, iv, &tag, &mut buffer),
        _ => return Err(OmemoError::Malformed("IV length")),
    };
    outcome.map(|()| buffer)
}

fn decrypt_with<C>(key: &[u8], iv: &[u8], tag: &Tag<U16>, buffer: &mut [u8]) -> Result<()>
where
    C: KeyInit + AeadInOut<TagSize = U16>,
{
    let cipher = C::new_from_slice(key).map_err(|_| OmemoError::Malformed("key length"))?;
    let nonce = aes_gcm::aead::Nonce::<C>::try_from(iv).map_err(|_| OmemoError::Malformed("IV length"))?;
    cipher.decrypt_inout_detached(&nonce, &[], buffer.into(), tag).map_err(|_| OmemoError::PayloadAuthentication)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::TryRngCore;
    use rand::rngs::OsRng;

    fn seal_text(text: &[u8]) -> Sealed {
        seal(Some(text), &mut OsRng.unwrap_err()).expect("seals")
    }

    #[test]
    fn opens_what_it_seals() {
        let sealed = seal_text(b"hello");
        let ciphertext = sealed.ciphertext.as_deref().expect("payload");
        let opened = open(&sealed.key_and_tag, &sealed.iv, ciphertext).expect("opens");
        assert_eq!(opened.as_slice(), b"hello");
    }

    #[test]
    fn ciphertext_is_not_the_plaintext() {
        let sealed = seal_text(b"attack at dawn!!");
        assert_ne!(sealed.ciphertext.as_deref(), Some(&b"attack at dawn!!"[..]));
    }

    #[test]
    fn each_message_gets_a_fresh_key_and_iv() {
        let first = seal_text(b"same");
        let second = seal_text(b"same");
        assert_ne!(first.key_and_tag.as_slice(), second.key_and_tag.as_slice());
        assert_ne!(first.iv, second.iv);
    }

    #[test]
    fn accepts_the_pre_2018_layout_with_the_tag_after_the_payload() {
        let sealed = seal_text(b"legacy");
        let mut payload = sealed.ciphertext.clone().expect("payload");
        payload.extend_from_slice(&sealed.key_and_tag[KEY_LEN..]);
        let opened = open(&sealed.key_and_tag[..KEY_LEN], &sealed.iv, &payload).expect("opens");
        assert_eq!(opened.as_slice(), b"legacy");
    }

    // Generated with Python's cryptography AESGCM: key 00..0f, nonce 00..0f, "sixteen-byte iv".
    #[test]
    fn decrypts_a_16_byte_iv_vector_from_another_implementation() {
        let key: Vec<u8> = (0u8..16).collect();
        let iv: Vec<u8> = (0u8..16).collect();
        let sealed = hex(LEGACY_VECTOR);
        let (ciphertext, tag) = sealed.split_at(sealed.len() - TAG_LEN);
        let mut key_and_tag = key.clone();
        key_and_tag.extend_from_slice(tag);
        let opened = open(&key_and_tag, &iv, ciphertext).expect("opens");
        assert_eq!(opened.as_slice(), b"sixteen-byte iv");
    }

    const LEGACY_VECTOR: &str = "d9c1ebeafce7a7ee93c1630ba416dee78aa044d88bb6e867303046feda5731";

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("hex")).collect()
    }

    #[test]
    fn rejects_a_flipped_ciphertext_bit() {
        let sealed = seal_text(b"integrity");
        let mut ciphertext = sealed.ciphertext.clone().expect("payload");
        ciphertext[0] ^= 1;
        assert!(matches!(open(&sealed.key_and_tag, &sealed.iv, &ciphertext), Err(OmemoError::PayloadAuthentication)));
    }

    #[test]
    fn rejects_unsupported_key_material_and_iv_lengths() {
        let sealed = seal_text(b"x");
        let ciphertext = sealed.ciphertext.clone().expect("payload");
        assert!(matches!(open(&sealed.key_and_tag[..20], &sealed.iv, &ciphertext), Err(OmemoError::Malformed(_))));
        assert!(matches!(open(&sealed.key_and_tag, &sealed.iv[..8], &ciphertext), Err(OmemoError::Malformed(_))));
    }

    #[test]
    fn key_transport_has_32_bytes_of_key_material_and_no_payload() {
        let sealed = seal(None, &mut OsRng.unwrap_err()).expect("seals");
        assert_eq!(sealed.key_and_tag.len(), KEY_LEN + TAG_LEN);
        assert!(sealed.ciphertext.is_none());
    }
}
