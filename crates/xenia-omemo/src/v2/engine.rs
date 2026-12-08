//! The engine's OMEMO 2 side: our bundle, building sessions from bundles and key
//! exchanges, and encrypting and decrypting key elements.

use libsignal_protocol::{GenericSignedPreKey, PreKeyRecord, SignedPreKeyRecord};
use prost::Message;
use rand::Rng;
use xmpp_parsers::jid::BareJid;
use zeroize::Zeroizing;

use super::crypto::{KEY_MATERIAL_LEN, PAYLOAD_KEY_LEN, open_payload};
use super::keys::{self, KEY_LEN, RemoteIdentity, generate};
use super::proto::OmemoKeyExchange;
use super::session::{Incoming, KeyExchange, RatchetError, Session};
use super::{Bundle, Encrypted, Key, x3dh};
use crate::Version;
use crate::decrypt::Decrypted;
use crate::encrypt::{DeviceAddress, SkipReason};
use crate::engine::{Engine, protocol_error};
use crate::error::{OmemoError, Result};
use crate::signal_store::Identities;
use crate::store::unix_now;

/// A key element larger than this is not a key exchange; refuse it unread.
const MAX_KEY_BYTES: usize = 4096;

fn private_key(bytes: Vec<u8>) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    let bytes = Zeroizing::new(bytes);
    Ok(Zeroizing::new(bytes.as_slice().try_into().map_err(|_| OmemoError::CorruptStore("private key length"))?))
}

impl Engine {
    pub fn own_bundle_v2(&self) -> Result<Bundle> {
        let protocol = |error| protocol_error(error);
        let signed = self.current_signed_prekey(Version::V2)?;
        let prekeys = self
            .unused_prekeys(Version::V2)?
            .iter()
            .map(|record| {
                let public = record.public_key().map_err(protocol)?;
                Ok((u32::from(record.id().map_err(protocol)?), keys::key(public.public_key_bytes(), "prekey")?))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Bundle {
            spk_id: signed.id().map_err(protocol)?.into(),
            spk: keys::key(signed.public_key().map_err(protocol)?.public_key_bytes(), "signed prekey")?,
            spks: signed
                .signature()
                .map_err(protocol)?
                .as_slice()
                .try_into()
                .map_err(|_| OmemoError::CorruptStore("signature length"))?,
            ik: self.own.ed25519,
            prekeys,
        })
    }

    /// Records a device's OMEMO 2 identity, or checks it against the one stored. A device
    /// keeps one identity across versions: its OMEMO 2 key must be the Ed25519 form of the
    /// key it used for OMEMO 0.3, and so shares that key's trust. Returns `false` for a
    /// different key.
    fn learn_identity_v2(&mut self, device: &DeviceAddress, identity: &RemoteIdentity) -> Result<bool> {
        let jid = device.jid.as_str();
        let mut curve = vec![0x05];
        curve.extend_from_slice(&identity.curve25519);
        match self.store.identity(jid, device.device_id)? {
            None => {
                let trust = Identities::initial_trust(&self.store, jid)?;
                let max = self.config.max_devices_per_account;
                self.store.insert_identity(jid, device.device_id, &curve, trust, unix_now(), max)?;
                self.store.set_identity_ed25519(jid, device.device_id, &identity.ed25519)?;
                Ok(true)
            }
            Some(row) if row.identity_key != curve => Ok(false),
            Some(row) => match row.ed25519_key {
                Some(stored) => Ok(stored == identity.ed25519),
                None => {
                    self.store.set_identity_ed25519(jid, device.device_id, &identity.ed25519)?;
                    Ok(true)
                }
            },
        }
    }

    /// Builds a session from a fetched OMEMO 2 bundle (X3DH as the initiator). The outer
    /// error is fatal, the inner one only rules out this device.
    pub(crate) fn build_session_v2(
        &mut self,
        device: &DeviceAddress,
        bundle: &Bundle,
    ) -> Result<std::result::Result<(), SkipReason>> {
        let invalid = |what: &str| Ok(Err(SkipReason::InvalidBundle(what.to_owned())));
        let Ok(identity) = RemoteIdentity::parse(&bundle.ik) else { return invalid("identity key") };
        if !identity.verify(&bundle.spk, &bundle.spks) {
            return invalid("signed prekey signature");
        }
        if bundle.prekeys.is_empty() {
            // XEP-0384: key exchanges without a one-time prekey are refused.
            return invalid("no prekeys");
        }
        let (pk_id, prekey) = bundle.prekeys[self.rng.random_range(0..bundle.prekeys.len())];
        let (ephemeral, ephemeral_public) = generate(&mut self.rng);
        let Ok(agreement) = x3dh::initiate(&self.own, &identity, &bundle.spk, &prekey, &ephemeral) else {
            return invalid("low-order key");
        };
        if !self.learn_identity_v2(device, &identity)? {
            return Ok(Err(SkipReason::IdentityChanged));
        }
        let exchange = KeyExchange { pk_id, spk_id: bundle.spk_id, ik: self.own.ed25519, ek: ephemeral_public };
        let session = Session::initiate(
            &agreement.shared_secret,
            agreement.associated_data,
            &bundle.spk,
            exchange,
            &mut self.rng,
        )?;
        self.store.store_session_v2(device.jid.as_str(), device.device_id, &session.serialize())?;
        Ok(Ok(()))
    }

    /// The stored session with a device. One that doesn't deserialize is deleted, so a fresh
    /// one replaces it instead of every message failing on it.
    fn stored_session_v2(&self, device: &DeviceAddress) -> Result<Option<Session>> {
        let Some(bytes) = self.store.session_v2(device.jid.as_str(), device.device_id)? else { return Ok(None) };
        match Session::deserialize(&Zeroizing::new(bytes)) {
            Ok(session) => Ok(Some(session)),
            Err(error) => {
                tracing::warn!(device = device.device_id, %error, "dropping an unreadable OMEMO 2 session");
                self.store.delete_session_v2(device.jid.as_str(), device.device_id)?;
                Ok(None)
            }
        }
    }

    pub(crate) fn encrypt_key_v2(&mut self, device: &DeviceAddress, key_material: &[u8]) -> Result<Key> {
        let mut session =
            self.stored_session_v2(device)?.ok_or_else(|| OmemoError::Protocol("no OMEMO 2 session".to_owned()))?;
        let (kex, data) = session.encrypt_key(key_material)?;
        self.store.store_session_v2(device.jid.as_str(), device.device_id, &session.serialize())?;
        Ok(Key { rid: device.device_id, kex, data })
    }

    pub async fn decrypt_v2(&mut self, sender: BareJid, encrypted: Encrypted) -> Result<Decrypted> {
        if encrypted.key_count() > self.config.max_keys_per_message {
            return Err(OmemoError::TooLarge("too many keys"));
        }
        if encrypted.keys.iter().flat_map(|group| &group.keys).any(|key| key.data.len() > MAX_KEY_BYTES) {
            return Err(OmemoError::TooLarge("key element"));
        }
        if encrypted.payload.as_ref().is_some_and(|payload| payload.len() > self.config.max_payload_bytes) {
            return Err(OmemoError::TooLarge("payload"));
        }
        let device = DeviceAddress { jid: sender, device_id: encrypted.sid };
        if device.jid == self.jid && device.device_id == self.device_id {
            return Err(OmemoError::Malformed("message claims to come from this device"));
        }
        let key = encrypted.key_for(&self.jid, self.device_id).ok_or(OmemoError::NotForThisDevice)?.clone();

        self.store.begin()?;
        let outcome = self.decrypt_v2_in_transaction(&device, &key, encrypted.payload.as_deref());
        let outcome = self.finish(outcome);
        if let Err(error) = &outcome {
            tracing::debug!(device = device.device_id, %error, "OMEMO 2 message not decrypted");
        }
        outcome
    }

    fn decrypt_v2_in_transaction(
        &mut self,
        device: &DeviceAddress,
        key: &Key,
        payload: Option<&[u8]>,
    ) -> Result<Decrypted> {
        let undecryptable = || OmemoError::Undecryptable { jid: device.jid.clone(), device_id: device.device_id };
        let jid = device.jid.as_str();
        let stored = self.stored_session_v2(device)?;

        let (session, incoming, key_material, new_session) = if key.kex {
            let exchange =
                OmemoKeyExchange::decode(key.data.as_slice()).map_err(|_| OmemoError::Malformed("key exchange"))?;
            let identity = RemoteIdentity::parse(&exchange.ik)?;
            let ephemeral = keys::key(&exchange.ek, "ephemeral key")?;
            let incoming =
                Incoming::from_message(exchange.message).map_err(|_| OmemoError::Malformed("key exchange message"))?;
            let built =
                KeyExchange { pk_id: exchange.pk_id, spk_id: exchange.spk_id, ik: identity.ed25519, ek: ephemeral };
            match stored {
                // The sender repeats its key exchange until we answer: same session.
                Some(mut session) if !session.active && session.key_exchange == built => {
                    let key_material =
                        session.decrypt(&incoming, &mut self.rng).map_err(|error| ratchet_error(error, device))?;
                    (session, incoming, key_material, false)
                }
                _ => {
                    let (session, key_material) = self.accept_key_exchange(device, &identity, built, &incoming)?;
                    (session, incoming, key_material, true)
                }
            }
        } else {
            let incoming = Incoming::parse(&key.data).map_err(|_| OmemoError::Malformed("OMEMO 2 message"))?;
            // No session to read it with: the sender's is one we lost. OMEMO 2 lets us start
            // a new one and say so with an empty message (XEP-0384 §6), which is what
            // `BrokenSession` asks for.
            let mut session =
                stored.ok_or(OmemoError::BrokenSession { jid: device.jid.clone(), device_id: device.device_id })?;
            let key_material =
                session.decrypt(&incoming, &mut self.rng).map_err(|error| ratchet_error(error, device))?;
            // The sender has our answer, so it stops repeating its key exchange: the prekey
            // it used can go.
            self.store.delete_prekeys_used_by(jid, device.device_id, Version::V2)?;
            (session, incoming, key_material, false)
        };

        let plaintext = match payload {
            Some(payload) => Some(open_payload(&key_material, payload)?.to_vec()),
            None if key_material.len() == PAYLOAD_KEY_LEN => None,
            None if key_material.len() == KEY_MATERIAL_LEN => return Err(OmemoError::Malformed("payload missing")),
            None => return Err(undecryptable()),
        };
        self.store.store_session_v2(jid, device.device_id, &session.serialize())?;

        if new_session {
            self.admit_new_session(&device.jid)?;
        }
        self.store.mark_omemo2(jid, device.device_id, true, unix_now())?;
        let (trust, fingerprint) =
            self.trust_of(device)?.ok_or(OmemoError::CorruptStore("identity missing after decryption"))?;
        if new_session {
            self.refill_prekeys(Version::V2)?;
        }
        let heartbeat = self.heartbeat_due(device, Version::V2, incoming.n(), incoming.ratchet_public());
        Ok(Decrypted {
            plaintext,
            version: Version::V2,
            sender_device: device.device_id,
            fingerprint,
            trust,
            new_session,
            republish_bundle: new_session,
            needs_reply: new_session || heartbeat,
        })
    }

    /// X3DH as the responder, and the session's first message.
    fn accept_key_exchange(
        &mut self,
        device: &DeviceAddress,
        identity: &RemoteIdentity,
        exchange: KeyExchange,
        incoming: &Incoming,
    ) -> Result<(Session, Zeroizing<Vec<u8>>)> {
        let undecryptable = || OmemoError::Undecryptable { jid: device.jid.clone(), device_id: device.device_id };
        let jid = device.jid.as_str();
        if let Some(used) = self.store.prekey_use(exchange.pk_id, Version::V2)? {
            // A prekey serves one exchange. The same exchange again is an old message
            // replayed after its session was replaced.
            let same = used.jid == jid
                && used.device_id == device.device_id
                && used.ephemeral_key.as_deref() == Some(&exchange.ek[..]);
            return Err(if same { OmemoError::Duplicate } else { undecryptable() });
        }
        let signed = self.store.signed_prekey(exchange.spk_id, Version::V2)?.ok_or_else(undecryptable)?;
        let signed = SignedPreKeyRecord::deserialize(&signed).map_err(|_| OmemoError::CorruptStore("signed prekey"))?;
        let signed = private_key(signed.private_key().map_err(protocol_error)?.serialize())?;
        let prekey = self.store.prekey(exchange.pk_id, Version::V2)?.ok_or_else(undecryptable)?;
        let prekey = PreKeyRecord::deserialize(&prekey).map_err(|_| OmemoError::CorruptStore("prekey"))?;
        let prekey = private_key(prekey.private_key().map_err(protocol_error)?.serialize())?;

        let agreement = x3dh::respond(&self.own, &signed, &prekey, identity, &exchange.ek)?;
        let pk_id = exchange.pk_id;
        let ephemeral = exchange.ek;
        let (session, key_material) = Session::respond(
            &agreement.shared_secret,
            agreement.associated_data,
            &signed,
            exchange,
            incoming,
            &mut self.rng,
        )
        .map_err(|error| ratchet_error(error, device))?;
        // Only an exchange that decrypted may change what we know about the device.
        if !self.learn_identity_v2(device, identity)? {
            return Err(OmemoError::IdentityChanged { jid: device.jid.clone(), device_id: device.device_id });
        }
        self.store.mark_prekey_used(pk_id, Version::V2, jid, device.device_id, &ephemeral, unix_now())?;
        Ok((session, key_material))
    }
}

fn ratchet_error(error: RatchetError, device: &DeviceAddress) -> OmemoError {
    match error {
        RatchetError::Duplicate => OmemoError::Duplicate,
        RatchetError::Malformed => OmemoError::Malformed("OMEMO 2 message"),
        RatchetError::Authentication | RatchetError::TooManySkipped => {
            OmemoError::Undecryptable { jid: device.jid.clone(), device_id: device.device_id }
        }
    }
}
