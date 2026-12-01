//! The Double Ratchet as OMEMO 2 configures it (XEP-0384 §4.4): X25519 ratchet keys,
//! HKDF-SHA-256 with info "OMEMO Root Chain" for the root chain, HMAC-SHA-256 with 0x01
//! (message key) and 0x02 (next chain key) for the message chains, and the AEAD in
//! [`super::crypto`] over `OMEMOMessage`s. Up to [`MAX_SKIP`] message keys are skipped
//! per message and [`MAX_SKIPPED_KEYS`] kept per session, oldest dropped first.
//!
//! It follows python-doubleratchet, which python-twomemo (Gajim) configures this way,
//! step for step, including its behaviour at the limits.

use std::collections::VecDeque;

use prost::Message;
use rand::{CryptoRng, Rng};
use zeroize::Zeroizing;

use super::crypto::{INFO_ROOT_CHAIN, decrypt_message, encrypt_message, hkdf, hmac, message_tag};
use super::keys::{KEY_LEN, dh, generate, key, public_of};
use super::proto::{
    OmemoAuthenticatedMessage, OmemoKeyExchange, OmemoMessage, SkippedKey, StoredKeyExchange, StoredSession,
};
use super::x3dh::ASSOCIATED_DATA_LEN;
use crate::error::{OmemoError, Result};

/// The most message keys one message may make us skip.
pub(crate) const MAX_SKIP: u32 = 1000;
/// The most skipped message keys kept per session.
pub(crate) const MAX_SKIPPED_KEYS: usize = 1000;
/// How many of the other side's past ratchet keys are remembered, so that a late copy of a
/// message on an old chain (an archive replaying what arrived live) reads as a duplicate.
const PAST_RATCHET_KEYS: usize = 64;

type Secret = Zeroizing<[u8; KEY_LEN]>;

#[derive(Clone)]
struct Chain {
    key: Secret,
    n: u32,
}

impl Chain {
    fn new(key: Secret) -> Self {
        Self { key, n: 0 }
    }

    fn step(&mut self) -> Result<Secret> {
        let message_key = hmac(&*self.key, &[&[0x01]]);
        self.key = hmac(&*self.key, &[&[0x02]]);
        self.n = self.n.checked_add(1).ok_or(OmemoError::Malformed("message counter overflow"))?;
        Ok(message_key)
    }
}

#[derive(Clone)]
struct Skipped {
    ratchet_public: [u8; KEY_LEN],
    n: u32,
    message_key: Secret,
}

/// Why a message did not decrypt.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RatchetError {
    /// The message key was used already: a duplicate or a replay.
    Duplicate,
    /// The tag did not verify, or the padding was wrong.
    Authentication,
    /// The message claims more than [`MAX_SKIP`] messages were skipped.
    TooManySkipped,
    /// Not an `OMEMOAuthenticatedMessage`.
    Malformed,
}

/// A parsed `OMEMOAuthenticatedMessage`.
pub(crate) struct Incoming {
    tag: Vec<u8>,
    /// The `OMEMOMessage` bytes exactly as received: the tag covers them.
    message: Vec<u8>,
    n: u32,
    pn: u32,
    ratchet_public: [u8; KEY_LEN],
    ciphertext: Vec<u8>,
}

impl Incoming {
    pub fn parse(bytes: &[u8]) -> std::result::Result<Self, RatchetError> {
        Self::from_message(OmemoAuthenticatedMessage::decode(bytes).map_err(|_| RatchetError::Malformed)?)
    }

    pub fn from_message(outer: OmemoAuthenticatedMessage) -> std::result::Result<Self, RatchetError> {
        let inner = OmemoMessage::decode(outer.message.as_slice()).map_err(|_| RatchetError::Malformed)?;
        let ratchet_public = key(&inner.dh_pub, "ratchet key").map_err(|_| RatchetError::Malformed)?;
        let ciphertext = inner.ciphertext.ok_or(RatchetError::Malformed)?;
        if outer.mac.len() != super::crypto::TAG_LEN {
            return Err(RatchetError::Malformed);
        }
        Ok(Self { tag: outer.mac, message: outer.message, n: inner.n, pn: inner.pn, ratchet_public, ciphertext })
    }

    pub fn n(&self) -> u32 {
        self.n
    }

    pub fn ratchet_public(&self) -> &[u8; KEY_LEN] {
        &self.ratchet_public
    }
}

#[derive(Clone)]
struct Ratchet {
    root_key: Secret,
    own_private: Secret,
    other_public: [u8; KEY_LEN],
    sending: Chain,
    previous_sending_n: u32,
    receiving: Option<Chain>,
    skipped: VecDeque<Skipped>,
    past_ratchet_keys: VecDeque<[u8; KEY_LEN]>,
}

fn root_step(root_key: &mut Secret, dh_output: &[u8]) -> Secret {
    let output = hkdf::<64>(&**root_key, dh_output, INFO_ROOT_CHAIN);
    root_key.copy_from_slice(&output[..32]);
    let mut chain_key = Zeroizing::new([0u8; KEY_LEN]);
    chain_key.copy_from_slice(&output[32..]);
    chain_key
}

impl Ratchet {
    fn initiate(shared_secret: &[u8; 32], their_signed_prekey: &[u8; KEY_LEN], own_private: Secret) -> Result<Self> {
        let mut root_key = Zeroizing::new(*shared_secret);
        let sending = Chain::new(root_step(&mut root_key, &*dh(&own_private, their_signed_prekey)?));
        Ok(Self {
            root_key,
            own_private,
            other_public: *their_signed_prekey,
            sending,
            previous_sending_n: 0,
            receiving: None,
            skipped: VecDeque::new(),
            past_ratchet_keys: VecDeque::new(),
        })
    }

    fn respond(
        shared_secret: &[u8; 32],
        signed_prekey: &[u8; KEY_LEN],
        their_ratchet_public: &[u8; KEY_LEN],
        own_private: Secret,
    ) -> Result<Self> {
        let mut root_key = Zeroizing::new(*shared_secret);
        let receiving = Chain::new(root_step(&mut root_key, &*dh(signed_prekey, their_ratchet_public)?));
        let sending = Chain::new(root_step(&mut root_key, &*dh(&own_private, their_ratchet_public)?));
        Ok(Self {
            root_key,
            own_private,
            other_public: *their_ratchet_public,
            sending,
            previous_sending_n: 0,
            receiving: Some(receiving),
            skipped: VecDeque::new(),
            past_ratchet_keys: VecDeque::new(),
        })
    }

    fn encrypt(&mut self, plaintext: &[u8], associated_data: &[u8]) -> Result<OmemoAuthenticatedMessage> {
        let n = self.sending.n;
        let message_key = self.sending.step()?;
        let message = OmemoMessage {
            n,
            pn: self.previous_sending_n,
            dh_pub: public_of(&self.own_private).to_vec(),
            ciphertext: Some(encrypt_message(&*message_key, plaintext)),
        }
        .encode_to_vec();
        let mac = message_tag(&*message_key, associated_data, &message).to_vec();
        Ok(OmemoAuthenticatedMessage { mac, message })
    }

    fn skip_to(&mut self, until: u32) -> std::result::Result<(), RatchetError> {
        let Some(chain) = self.receiving.as_mut() else { return Ok(()) };
        while chain.n < until {
            let n = chain.n;
            let message_key = chain.step().map_err(|_| RatchetError::Malformed)?;
            self.skipped.push_back(Skipped { ratchet_public: self.other_public, n, message_key });
        }
        Ok(())
    }

    fn decrypt<R: Rng + CryptoRng>(
        &mut self,
        incoming: &Incoming,
        associated_data: &[u8],
        rng: &mut R,
    ) -> std::result::Result<Zeroizing<Vec<u8>>, RatchetError> {
        if let Some(index) =
            self.skipped.iter().position(|s| s.ratchet_public == incoming.ratchet_public && s.n == incoming.n)
        {
            let plaintext = decrypt_message(
                &*self.skipped[index].message_key,
                associated_data,
                &incoming.message,
                &incoming.tag,
                &incoming.ciphertext,
            )
            .ok_or(RatchetError::Authentication)?;
            self.skipped.remove(index);
            return Ok(plaintext);
        }

        // Every key of that chain that wasn't skipped was used: the message was read before.
        if self.past_ratchet_keys.contains(&incoming.ratchet_public) {
            return Err(RatchetError::Duplicate);
        }
        let mut next = self.clone();
        if incoming.ratchet_public != next.other_public {
            if next.receiving.is_some() {
                next.past_ratchet_keys.push_back(next.other_public);
                if next.past_ratchet_keys.len() > PAST_RATCHET_KEYS {
                    next.past_ratchet_keys.pop_front();
                }
            }
            if let Some(chain) = &next.receiving {
                // Past the limit the old chain's keys are not worked out at all; its late
                // messages are lost, as with python-doubleratchet.
                let missed = incoming.pn.saturating_sub(chain.n);
                if missed <= MAX_SKIP {
                    next.skip_to(incoming.pn)?;
                }
            }
            next.other_public = incoming.ratchet_public;
            let dh_receive = dh(&next.own_private, &incoming.ratchet_public).map_err(|_| RatchetError::Malformed)?;
            next.receiving = Some(Chain::new(root_step(&mut next.root_key, &*dh_receive)));
            let (own_private, _) = generate(rng);
            next.own_private = own_private;
            let dh_send = dh(&next.own_private, &incoming.ratchet_public).map_err(|_| RatchetError::Malformed)?;
            next.previous_sending_n = next.sending.n;
            next.sending = Chain::new(root_step(&mut next.root_key, &*dh_send));
        }
        let received = next.receiving.as_ref().map_or(0, |chain| chain.n);
        if incoming.n < received {
            return Err(RatchetError::Duplicate);
        }
        if incoming.n - received > MAX_SKIP {
            return Err(RatchetError::TooManySkipped);
        }
        next.skip_to(incoming.n)?;
        let message_key =
            next.receiving.as_mut().ok_or(RatchetError::Malformed)?.step().map_err(|_| RatchetError::Malformed)?;
        let plaintext =
            decrypt_message(&*message_key, associated_data, &incoming.message, &incoming.tag, &incoming.ciphertext)
                .ok_or(RatchetError::Authentication)?;
        while next.skipped.len() > MAX_SKIPPED_KEYS {
            next.skipped.pop_front();
        }
        *self = next;
        Ok(plaintext)
    }
}

/// The key exchange that built a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyExchange {
    pub pk_id: u32,
    pub spk_id: u32,
    pub ik: [u8; KEY_LEN],
    pub ek: [u8; KEY_LEN],
}

/// A session with one device.
#[derive(Clone)]
pub(crate) struct Session {
    ratchet: Ratchet,
    associated_data: [u8; ASSOCIATED_DATA_LEN],
    /// We built it from the other device's bundle.
    pub active: bool,
    /// Something arrived on it, so the other device has it too.
    pub confirmed: bool,
    pub key_exchange: KeyExchange,
}

impl Session {
    /// Starts a session from a bundle; the first message carries `key_exchange`.
    pub fn initiate<R: Rng + CryptoRng>(
        shared_secret: &[u8; 32],
        associated_data: [u8; ASSOCIATED_DATA_LEN],
        their_signed_prekey: &[u8; KEY_LEN],
        key_exchange: KeyExchange,
        rng: &mut R,
    ) -> Result<Self> {
        let (own_private, _) = generate(rng);
        Self::initiate_with(shared_secret, associated_data, their_signed_prekey, key_exchange, own_private)
    }

    pub(crate) fn initiate_with(
        shared_secret: &[u8; 32],
        associated_data: [u8; ASSOCIATED_DATA_LEN],
        their_signed_prekey: &[u8; KEY_LEN],
        key_exchange: KeyExchange,
        own_private: Secret,
    ) -> Result<Self> {
        Ok(Self {
            ratchet: Ratchet::initiate(shared_secret, their_signed_prekey, own_private)?,
            associated_data,
            active: true,
            confirmed: false,
            key_exchange,
        })
    }

    /// Accepts a session another device started, and decrypts the message that came with it.
    pub fn respond<R: Rng + CryptoRng>(
        shared_secret: &[u8; 32],
        associated_data: [u8; ASSOCIATED_DATA_LEN],
        signed_prekey: &[u8; KEY_LEN],
        key_exchange: KeyExchange,
        first: &Incoming,
        rng: &mut R,
    ) -> std::result::Result<(Self, Zeroizing<Vec<u8>>), RatchetError> {
        let (own_private, _) = generate(rng);
        let ratchet = Ratchet::respond(shared_secret, signed_prekey, &first.ratchet_public, own_private)
            .map_err(|_| RatchetError::Malformed)?;
        let mut session = Self { ratchet, associated_data, active: false, confirmed: false, key_exchange };
        let plaintext = session.decrypt(first, rng)?;
        Ok((session, plaintext))
    }

    /// Encrypts key material into an `OMEMOAuthenticatedMessage`.
    #[cfg(test)]
    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        Ok(self.ratchet.encrypt(plaintext, &self.associated_data)?.encode_to_vec())
    }

    /// Encrypts key material for a `<key>` element: an `OMEMOKeyExchange` around the
    /// message while [`Session::needs_key_exchange`], else the bare message. Returns whether
    /// it is a key exchange, and the bytes.
    pub fn encrypt_key(&mut self, plaintext: &[u8]) -> Result<(bool, Vec<u8>)> {
        let message = self.ratchet.encrypt(plaintext, &self.associated_data)?;
        if !self.needs_key_exchange() {
            return Ok((false, message.encode_to_vec()));
        }
        let exchange = OmemoKeyExchange {
            pk_id: self.key_exchange.pk_id,
            spk_id: self.key_exchange.spk_id,
            ik: self.key_exchange.ik.to_vec(),
            ek: self.key_exchange.ek.to_vec(),
            message,
        };
        Ok((true, exchange.encode_to_vec()))
    }

    /// Decrypts an `OMEMOAuthenticatedMessage`. Nothing changes when it fails.
    pub fn decrypt<R: Rng + CryptoRng>(
        &mut self,
        incoming: &Incoming,
        rng: &mut R,
    ) -> std::result::Result<Zeroizing<Vec<u8>>, RatchetError> {
        let plaintext = self.ratchet.decrypt(incoming, &self.associated_data, rng)?;
        self.confirmed = true;
        Ok(plaintext)
    }

    /// Whether the message to this device must carry the key exchange: we built the session
    /// and nothing has come back on it yet.
    pub fn needs_key_exchange(&self) -> bool {
        self.active && !self.confirmed
    }

    pub fn serialize(&self) -> Zeroizing<Vec<u8>> {
        let ratchet = &self.ratchet;
        let stored = StoredSession {
            root_key: ratchet.root_key.to_vec(),
            own_ratchet_private: ratchet.own_private.to_vec(),
            other_ratchet_public: ratchet.other_public.to_vec(),
            sending_chain_key: ratchet.sending.key.to_vec(),
            sending_n: ratchet.sending.n,
            previous_sending_n: ratchet.previous_sending_n,
            receiving_chain_key: ratchet.receiving.as_ref().map(|chain| chain.key.to_vec()),
            receiving_n: ratchet.receiving.as_ref().map_or(0, |chain| chain.n),
            skipped: ratchet
                .skipped
                .iter()
                .map(|s| SkippedKey {
                    ratchet_public: s.ratchet_public.to_vec(),
                    n: s.n,
                    message_key: s.message_key.to_vec(),
                })
                .collect(),
            associated_data: self.associated_data.to_vec(),
            active: self.active,
            confirmed: self.confirmed,
            key_exchange: Some(StoredKeyExchange {
                pk_id: self.key_exchange.pk_id,
                spk_id: self.key_exchange.spk_id,
                ik: self.key_exchange.ik.to_vec(),
                ek: self.key_exchange.ek.to_vec(),
            }),
            past_ratchet_keys: ratchet.past_ratchet_keys.iter().map(|key| key.to_vec()).collect(),
        };
        let bytes = Zeroizing::new(stored.encode_to_vec());
        wipe(stored);
        bytes
    }

    pub fn deserialize(bytes: &[u8]) -> Result<Self> {
        let corrupt = || OmemoError::CorruptStore("OMEMO 2 session");
        let stored = StoredSession::decode(bytes).map_err(|_| corrupt())?;
        let secret = |bytes: &[u8]| -> Result<Secret> { Ok(Zeroizing::new(key(bytes, "").map_err(|_| corrupt())?)) };
        let key_exchange = stored.key_exchange.as_ref().ok_or_else(corrupt)?;
        let session = Self {
            ratchet: Ratchet {
                root_key: secret(&stored.root_key)?,
                own_private: secret(&stored.own_ratchet_private)?,
                other_public: key(&stored.other_ratchet_public, "").map_err(|_| corrupt())?,
                sending: Chain { key: secret(&stored.sending_chain_key)?, n: stored.sending_n },
                previous_sending_n: stored.previous_sending_n,
                receiving: stored
                    .receiving_chain_key
                    .as_deref()
                    .map(|chain_key| Ok::<_, OmemoError>(Chain { key: secret(chain_key)?, n: stored.receiving_n }))
                    .transpose()?,
                skipped: stored
                    .skipped
                    .iter()
                    .map(|s| {
                        Ok(Skipped {
                            ratchet_public: key(&s.ratchet_public, "").map_err(|_| corrupt())?,
                            n: s.n,
                            message_key: secret(&s.message_key)?,
                        })
                    })
                    .collect::<Result<_>>()?,
                past_ratchet_keys: stored
                    .past_ratchet_keys
                    .iter()
                    .map(|bytes| key(bytes, "").map_err(|_| corrupt()))
                    .collect::<Result<_>>()?,
            },
            associated_data: stored.associated_data.as_slice().try_into().map_err(|_| corrupt())?,
            active: stored.active,
            confirmed: stored.confirmed,
            key_exchange: KeyExchange {
                pk_id: key_exchange.pk_id,
                spk_id: key_exchange.spk_id,
                ik: key(&key_exchange.ik, "").map_err(|_| corrupt())?,
                ek: key(&key_exchange.ek, "").map_err(|_| corrupt())?,
            },
        };
        wipe(stored);
        Ok(session)
    }
}

fn wipe(mut stored: StoredSession) {
    use zeroize::Zeroize;
    stored.root_key.zeroize();
    stored.own_ratchet_private.zeroize();
    stored.sending_chain_key.zeroize();
    if let Some(chain_key) = stored.receiving_chain_key.as_mut() {
        chain_key.zeroize();
    }
    for skipped in &mut stored.skipped {
        skipped.message_key.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::TryRngCore;
    use rand::rngs::OsRng;

    fn pair() -> (Session, Session, Vec<u8>) {
        let mut rng = OsRng.unwrap_err();
        let secret = [9u8; 32];
        let ad = [3u8; ASSOCIATED_DATA_LEN];
        let (spk_private, spk_public) = generate(&mut rng);
        let kex = KeyExchange { pk_id: 1, spk_id: 1, ik: [0; 32], ek: [0; 32] };
        let mut alice = Session::initiate(&secret, ad, &spk_public, kex.clone(), &mut rng).expect("initiates");
        let first = alice.encrypt(b"first").expect("encrypts");
        let incoming = Incoming::parse(&first).expect("parses");
        let (bob, plaintext) = Session::respond(&secret, ad, &spk_private, kex, &incoming, &mut rng).expect("responds");
        assert_eq!(plaintext.as_slice(), b"first");
        (alice, bob, first)
    }

    fn decrypt(session: &mut Session, bytes: &[u8]) -> std::result::Result<Vec<u8>, RatchetError> {
        let incoming = Incoming::parse(bytes)?;
        session.decrypt(&incoming, &mut OsRng.unwrap_err()).map(|p| p.to_vec())
    }

    #[test]
    fn both_sides_ratchet_and_out_of_order_messages_decrypt_once() {
        let (mut alice, mut bob, first) = pair();
        assert_eq!(decrypt(&mut bob, &first), Err(RatchetError::Duplicate));
        let one = bob.encrypt(b"one").expect("encrypts");
        let two = bob.encrypt(b"two").expect("encrypts");
        assert_eq!(decrypt(&mut alice, &two).expect("decrypts"), b"two");
        assert!(alice.confirmed);
        assert_eq!(decrypt(&mut alice, &one).expect("decrypts"), b"one");
        assert_eq!(decrypt(&mut alice, &one), Err(RatchetError::Duplicate));
        let three = alice.encrypt(b"three").expect("encrypts");
        assert_eq!(decrypt(&mut bob, &three).expect("decrypts"), b"three");
    }

    #[test]
    fn a_late_copy_from_an_old_chain_is_a_duplicate() {
        let (mut alice, mut bob, first) = pair();
        let reply = bob.encrypt(b"reply").expect("encrypts");
        decrypt(&mut alice, &reply).expect("decrypts");
        let next = alice.encrypt(b"next").expect("encrypts");
        decrypt(&mut bob, &next).expect("decrypts");
        let mut bob = Session::deserialize(&bob.serialize()).expect("restores");
        assert_eq!(decrypt(&mut bob, &first), Err(RatchetError::Duplicate));
    }

    #[test]
    fn a_tampered_message_changes_nothing() {
        let (mut alice, mut bob, _) = pair();
        let mut bytes = bob.encrypt(b"x").expect("encrypts");
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        let before = alice.serialize();
        assert_eq!(decrypt(&mut alice, &bytes), Err(RatchetError::Authentication));
        assert_eq!(alice.serialize(), before);
    }

    #[test]
    fn skipping_more_than_the_limit_is_refused() {
        let (mut alice, mut bob, _) = pair();
        for _ in 0..=MAX_SKIP {
            bob.encrypt(b"lost").expect("encrypts");
        }
        let late = bob.encrypt(b"late").expect("encrypts");
        assert_eq!(decrypt(&mut alice, &late), Err(RatchetError::TooManySkipped));
    }

    #[test]
    fn sessions_survive_storage() {
        let (alice, mut bob, _) = pair();
        let mut alice = Session::deserialize(&alice.serialize()).expect("restores");
        let reply = bob.encrypt(b"stored").expect("encrypts");
        assert_eq!(decrypt(&mut alice, &reply).expect("decrypts"), b"stored");
        let mut bob = Session::deserialize(&bob.serialize()).expect("restores");
        let next = alice.encrypt(b"again").expect("encrypts");
        assert_eq!(decrypt(&mut bob, &next).expect("decrypts"), b"again");
    }
}
