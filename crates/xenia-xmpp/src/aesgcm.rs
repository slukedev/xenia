//! Encrypted files (XEP-0454, OMEMO media sharing): the file is encrypted with AES-256-GCM and a
//! fresh key, uploaded as is, and shared as `aesgcm://host/path#<iv><key>` inside the encrypted
//! message. The GCM here is aes-gcm's construction (its AES, counter mode and GHASH) run
//! incrementally, so files of any size stream through without being held in memory.

use aes_gcm::aes::{
    Aes256,
    cipher::{BlockCipherEncrypt, KeyInit},
};
use ctr::cipher::{KeyIvInit, StreamCipher};
use ghash::{GHash, universal_hash::UniversalHash};
use rand::{TryRngCore, rngs::OsRng};
use reqwest::Url;
use zeroize::Zeroize;

/// The GCM tag, appended to the ciphertext.
pub(crate) const TAG_LEN: usize = 16;
const KEY_LEN: usize = 32;
/// XEP-0454 asks for 12-byte IVs; older Conversations versions used 16, which still decrypt.
const IV_LEN: usize = 12;
const LEGACY_IV_LEN: usize = 16;

type Ctr = ctr::Ctr32BE<Aes256>;

/// A file's key and IV, as carried in the URL fragment.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FileKey {
    pub key: [u8; KEY_LEN],
    pub iv: Vec<u8>,
}

impl std::fmt::Debug for FileKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FileKey(..)")
    }
}

impl Drop for FileKey {
    fn drop(&mut self) {
        self.key.zeroize();
        self.iv.zeroize();
    }
}

impl FileKey {
    /// A fresh random key and 12-byte IV.
    pub fn generate() -> Self {
        let mut key = [0u8; KEY_LEN];
        let mut iv = vec![0u8; IV_LEN];
        let mut rng = OsRng;
        // The OS random source doesn't fail on the platforms we ship; if it ever does, an
        // all-zero key must not go out, so this stops here.
        #[expect(clippy::expect_used, reason = "no safe way to continue without randomness")]
        {
            rng.try_fill_bytes(&mut key).expect("the OS random source works");
            rng.try_fill_bytes(&mut iv).expect("the OS random source works");
        }
        Self { key, iv }
    }

    fn fragment(&self) -> String {
        self.iv.iter().chain(self.key.iter()).map(|b| format!("{b:02x}")).collect()
    }

    fn from_fragment(fragment: &str) -> Option<Self> {
        let bytes = decode_hex(fragment)?;
        let iv_len = match bytes.len() {
            n if n == IV_LEN + KEY_LEN => IV_LEN,
            n if n == LEGACY_IV_LEN + KEY_LEN => LEGACY_IV_LEN,
            _ => return None,
        };
        let mut key = [0u8; KEY_LEN];
        key.copy_from_slice(&bytes[iv_len..]);
        Some(Self { key, iv: bytes[..iv_len].to_vec() })
    }
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            let high = char::from(pair[0]).to_digit(16)?;
            let low = char::from(pair[1]).to_digit(16)?;
            u8::try_from(high << 4 | low).ok()
        })
        .collect()
}

/// An `aesgcm://` link: where the encrypted file is (https) and its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EncryptedLink {
    pub https: Url,
    pub key: FileKey,
}

/// Reads an `aesgcm://` URL; the file itself must be served over https.
pub(crate) fn parse_link(text: &str, allow_loopback_http: bool) -> Option<EncryptedLink> {
    let rest = text.trim().strip_prefix("aesgcm://")?;
    let (location, fragment) = rest.split_once('#')?;
    let key = FileKey::from_fragment(fragment)?;
    let https = crate::limits::checked_url(&format!("https://{location}"), allow_loopback_http)?;
    Some(EncryptedLink { https, key })
}

/// The `aesgcm://` URL for a file uploaded to `https` with `key`.
pub(crate) fn link(https: &Url, key: &FileKey) -> String {
    let mut location = https.clone();
    location.set_fragment(None);
    let rest = location.as_str().split_once("://").map_or(location.as_str(), |(_, rest)| rest);
    format!("aesgcm://{rest}#{}", key.fragment())
}

/// AES-256-GCM over a stream: feed it the data in pieces of any size, then take the tag.
pub(crate) struct GcmStream {
    ctr: Ctr,
    ghash: GHash,
    mask: [u8; 16],
    /// Ciphertext not yet hashed (less than one block).
    pending: Vec<u8>,
    len: u64,
}

impl GcmStream {
    pub fn new(key: &FileKey) -> Self {
        let aes = Aes256::new(&key.key.into());
        let mut hash_key = ghash::Key::default();
        aes.encrypt_block(&mut hash_key);
        let ghash = GHash::new(&hash_key);
        let j0: [u8; 16] = if key.iv.len() == IV_LEN {
            let mut block = [0u8; 16];
            block[..IV_LEN].copy_from_slice(&key.iv);
            block[15] = 1;
            block
        } else {
            // Any other IV length: J0 = GHASH(IV padded, then its length in bits) (SP 800-38D).
            let mut derive = ghash.clone();
            derive.update_padded(&key.iv);
            let mut lengths = ghash::Block::default();
            lengths[8..].copy_from_slice(&((key.iv.len() as u64) * 8).to_be_bytes());
            derive.update(&[lengths]);
            derive.finalize().into()
        };
        let mut ctr = Ctr::new(&key.key.into(), &j0.into());
        let mut mask = [0u8; 16];
        ctr.apply_keystream(&mut mask);
        Self { ctr, ghash, mask, pending: Vec::with_capacity(16), len: 0 }
    }

    fn hash(&mut self, ciphertext: &[u8]) {
        self.len += ciphertext.len() as u64;
        let mut data = ciphertext;
        if !self.pending.is_empty() {
            let take = (16 - self.pending.len()).min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.pending.len() < 16 {
                return;
            }
            let block = ghash::Block::try_from(self.pending.as_slice()).unwrap_or_default();
            self.ghash.update(&[block]);
            self.pending.clear();
        }
        let whole = data.len() - data.len() % 16;
        let blocks: Vec<ghash::Block> =
            data[..whole].chunks_exact(16).map(|c| ghash::Block::try_from(c).unwrap_or_default()).collect();
        self.ghash.update(&blocks);
        self.pending.extend_from_slice(&data[whole..]);
    }

    pub fn encrypt(&mut self, buf: &mut [u8]) {
        self.ctr.apply_keystream(buf);
        self.hash(buf);
    }

    pub fn decrypt(&mut self, buf: &mut [u8]) {
        self.hash(buf);
        self.ctr.apply_keystream(buf);
    }

    pub fn tag(mut self) -> [u8; TAG_LEN] {
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            self.ghash.update_padded(&pending);
        }
        let mut lengths = ghash::Block::default();
        lengths[8..].copy_from_slice(&(self.len * 8).to_be_bytes());
        self.ghash.update(&[lengths]);
        let mut tag: [u8; TAG_LEN] = self.ghash.finalize().into();
        for (byte, mask) in tag.iter_mut().zip(self.mask) {
            *byte ^= mask;
        }
        tag
    }

    /// Whether the data fed in matches `expected`, compared in constant time.
    pub fn verify(self, expected: &[u8]) -> bool {
        let tag = self.tag();
        expected.len() == TAG_LEN && tag.iter().zip(expected).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0
    }
}

#[cfg(test)]
mod tests {
    use aes_gcm::{AeadInOut, Aes256Gcm, Nonce};

    use super::*;

    fn key() -> FileKey {
        FileKey { key: [7; 32], iv: vec![3; 12] }
    }

    fn reference(key: &FileKey, plaintext: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let cipher = Aes256Gcm::new(&key.key.into());
        let mut buf = plaintext.to_vec();
        let nonce = Nonce::try_from(key.iv.as_slice()).expect("12 bytes");
        let tag = cipher.encrypt_inout_detached(&nonce, &[], buf.as_mut_slice().into()).expect("encrypts");
        (buf, tag.to_vec())
    }

    #[test]
    fn streaming_matches_aes_gcm_for_any_chunking() {
        let plaintext: Vec<u8> = (0..1000u32).map(|i| (i * 31 % 251) as u8).collect();
        let (expected, expected_tag) = reference(&key(), &plaintext);
        for chunk in [1, 7, 16, 17, 333, 1000] {
            let mut stream = GcmStream::new(&key());
            let mut out = plaintext.clone();
            for piece in out.chunks_mut(chunk) {
                stream.encrypt(piece);
            }
            assert_eq!(out, expected, "chunk {chunk}");
            assert_eq!(stream.tag().to_vec(), expected_tag, "chunk {chunk}");
        }
    }

    #[test]
    fn decryption_round_trips_and_catches_tampering() {
        let plaintext = b"a photo, honestly".to_vec();
        let (ciphertext, tag) = reference(&key(), &plaintext);
        let mut stream = GcmStream::new(&key());
        let mut out = ciphertext.clone();
        stream.decrypt(&mut out);
        assert_eq!(out, plaintext);
        assert!(stream.verify(&tag));

        let mut tampered = ciphertext;
        tampered[3] ^= 1;
        let mut stream = GcmStream::new(&key());
        stream.decrypt(&mut tampered);
        assert!(!stream.verify(&tag));
    }

    #[test]
    fn legacy_sixteen_byte_ivs_match_aes_gcm() {
        use aes_gcm::{AesGcm, aes::cipher::consts::U16};
        let key = FileKey { key: [9; 32], iv: vec![5; 16] };
        let cipher = AesGcm::<Aes256, U16>::new(&key.key.into());
        let mut expected = b"old conversations".to_vec();
        let nonce = aes_gcm::Nonce::<U16>::try_from(key.iv.as_slice()).expect("16 bytes");
        let tag = cipher.encrypt_inout_detached(&nonce, &[], expected.as_mut_slice().into()).expect("encrypts");
        let mut stream = GcmStream::new(&key);
        let mut out = b"old conversations".to_vec();
        stream.encrypt(&mut out);
        assert_eq!(out, expected);
        assert_eq!(stream.tag().to_vec(), tag.to_vec());
    }

    #[test]
    fn links_round_trip_and_need_https_locations() {
        let https = Url::parse("https://up.example.org/f/abc/photo.jpg").expect("url");
        let key = FileKey::generate();
        let text = link(&https, &key);
        assert!(text.starts_with("aesgcm://up.example.org/f/abc/photo.jpg#"));
        assert_eq!(text.len() - text.find('#').expect("fragment") - 1, 88);
        let parsed = parse_link(&text, false).expect("parses");
        assert_eq!(parsed.https, https);
        assert_eq!(parsed.key, key);
        assert!(parse_link("aesgcm://up.example.org/x#00", false).is_none(), "short key");
        assert!(parse_link("https://up.example.org/x", false).is_none());
    }
}
