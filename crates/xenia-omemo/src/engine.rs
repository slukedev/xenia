//! The OMEMO state machine. Runs on the engine thread only: libsignal's stores are
//! not `Send`, and one thread owning the database serializes every ratchet update.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant, SystemTime};

use libsignal_protocol::{
    CiphertextMessageType, GenericSignedPreKey, IdentityKey, IdentityKeyPair, KeyPair, PreKeyRecord,
    PreKeySignalMessage, ProtocolAddress, SessionRecord, SignalMessage, SignalProtocolError, SignedPreKeyRecord,
    Timestamp, UsePQRatchet, message_decrypt_prekey, message_decrypt_signal, message_encrypt, process_prekey_bundle,
};
use rand::rngs::OsRng;
use rand::{Rng, TryRngCore, rand_core::UnwrapErr};
use tokio::sync::oneshot;
use xmpp_parsers::jid::BareJid;
use xmpp_parsers::legacy_omemo::{Bundle, Encrypted, Header, IV, Key, Payload};
use zeroize::Zeroizing;

use crate::bundle;
use crate::config::OmemoConfig;
use crate::decrypt::{Decrypted, check_limits};
use crate::encrypt::{DeviceAddress, EncryptOutcome, SkipReason, SkippedDevice};
use crate::error::{OmemoError, Result};
use crate::payload;
use crate::signal_store::{Identities, NoKyberPreKeys, PreKeys, Sessions, SignedPreKeys, into_store_error};
use crate::store::{AccountRow, Store, StoreLocation, unix_now};
use crate::trust::{Fingerprint, Trust};

/// OMEMO device ids are random 31-bit numbers, never 0.
const MAX_DEVICE_ID: u32 = 0x7FFF_FFFF;
/// libsignal's registration ids are 14-bit; OMEMO never sends them.
const MAX_REGISTRATION_ID: u32 = 16380;

/// The devices an outgoing message is for, sorted out before bundles are fetched.
#[derive(Debug)]
pub(crate) struct Plan {
    ready: Vec<DeviceAddress>,
    pub need_bundle: Vec<DeviceAddress>,
    skipped: Vec<SkippedDevice>,
    /// Recipients other than ourselves; each must end up with at least one device.
    contacts: Vec<BareJid>,
}

pub(crate) type Fetched = (DeviceAddress, std::result::Result<Option<Bundle>, String>);

/// A device as listed to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The OMEMO device id.
    pub device_id: u32,
    /// What the user compares.
    pub fingerprint: Fingerprint,
    /// The user's decision so far.
    pub trust: Trust,
    /// Whether a session exists, i.e. messages have been exchanged.
    pub has_session: bool,
}

pub(crate) struct Engine {
    store: Store,
    jid: BareJid,
    device_id: u32,
    registration_id: u32,
    key_pair: IdentityKeyPair,
    config: OmemoConfig,
    rng: UnwrapErr<OsRng>,
    last_rebuild: HashMap<DeviceAddress, Instant>,
    shutdown: Option<oneshot::Sender<()>>,
}

fn seconds(duration: Duration) -> i64 {
    i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
}

fn address(device: &DeviceAddress) -> ProtocolAddress {
    ProtocolAddress::new(device.jid.to_string(), device.device_id.into())
}

fn protocol_error(error: SignalProtocolError) -> OmemoError {
    match into_store_error(error) {
        Ok(store_error) => store_error,
        Err(error) => OmemoError::Protocol(error.to_string()),
    }
}

impl Engine {
    pub fn open(location: &StoreLocation, jid: &BareJid, config: OmemoConfig) -> Result<Self> {
        let store = Store::open(location)?;
        let mut rng = OsRng.unwrap_err();
        let account = match store.account()? {
            Some(account) if account.jid == jid.as_str() => account,
            Some(account) => {
                return Err(OmemoError::AccountMismatch { stored: account.jid, requested: jid.clone() });
            }
            None => {
                let account = AccountRow {
                    jid: jid.to_string(),
                    device_id: rng.random_range(1..=MAX_DEVICE_ID),
                    registration_id: rng.random_range(1..=MAX_REGISTRATION_ID),
                    identity_key_pair: IdentityKeyPair::generate(&mut rng).serialize().into_vec(),
                };
                store.create_account(&account)?;
                account
            }
        };
        let key_pair = IdentityKeyPair::try_from(account.identity_key_pair.as_slice())
            .map_err(|_| OmemoError::CorruptStore("identity key pair"))?;
        let mut engine = Self {
            store,
            jid: jid.clone(),
            device_id: account.device_id,
            registration_id: account.registration_id,
            key_pair,
            config,
            rng,
            last_rebuild: HashMap::new(),
            shutdown: None,
        };
        engine.maintain()?;
        Ok(engine)
    }

    pub fn device_id(&self) -> u32 {
        self.device_id
    }

    /// Asks the engine thread to stop after this job; `closed` fires once the store
    /// is closed.
    pub fn shut_down(&mut self, closed: oneshot::Sender<()>) {
        self.shutdown = Some(closed);
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown.is_some()
    }

    /// Closes the store, then tells whoever asked for the shutdown.
    pub fn close(mut self) {
        let closed = self.shutdown.take();
        drop(self);
        if let Some(closed) = closed {
            let _ = closed.send(());
        }
    }

    /// Runs `work` in one transaction: every change commits together or not at all.
    fn transaction<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.store.begin()?;
        let outcome = work(self);
        self.finish(outcome)
    }

    fn finish<T>(&self, outcome: Result<T>) -> Result<T> {
        match outcome {
            Ok(value) => {
                self.store.commit()?;
                Ok(value)
            }
            Err(error) => {
                self.store.rollback()?;
                Err(error)
            }
        }
    }

    // Own keys

    pub fn own_fingerprint(&self) -> Fingerprint {
        Fingerprint::of(self.key_pair.identity_key())
    }

    pub fn own_bundle(&self) -> Result<Bundle> {
        let signed = self.store.current_signed_prekey()?.ok_or(OmemoError::CorruptStore("no signed prekey"))?;
        let signed =
            SignedPreKeyRecord::deserialize(&signed.record).map_err(|_| OmemoError::CorruptStore("signed prekey"))?;
        let prekeys = self
            .store
            .unused_prekeys()?
            .iter()
            .map(|bytes| PreKeyRecord::deserialize(bytes).map_err(|_| OmemoError::CorruptStore("prekey")))
            .collect::<Result<Vec<_>>>()?;
        bundle::own_bundle(self.key_pair.identity_key(), &signed, &prekeys)
    }

    /// Rotates the signed prekey when due, drops expired keys and refills the
    /// one-time prekeys. Returns whether the published bundle has to be replaced.
    pub fn maintain(&mut self) -> Result<bool> {
        self.transaction(|engine| {
            let now = unix_now();
            let mut changed = false;
            let rotation_due = match engine.store.current_signed_prekey()? {
                None => true,
                Some(current) => {
                    now.saturating_sub(current.created_at) >= seconds(engine.config.signed_prekey_rotation)
                }
            };
            if rotation_due {
                engine.generate_signed_prekey(now)?;
                changed = true;
            }
            engine.store.delete_signed_prekeys_superseded_before(
                now.saturating_sub(seconds(engine.config.signed_prekey_grace)),
            )?;
            engine.store.delete_prekeys_used_before(now.saturating_sub(seconds(engine.config.used_prekey_grace)))?;
            changed |= engine.refill_prekeys()?;
            Ok(changed)
        })
    }

    pub fn rotate_signed_prekey(&mut self) -> Result<()> {
        self.transaction(|engine| engine.generate_signed_prekey(unix_now()))
    }

    fn generate_signed_prekey(&mut self, now: i64) -> Result<()> {
        let id = self.store.allocate_signed_prekey_id()?;
        let key_pair = KeyPair::generate(&mut self.rng);
        let signature = self
            .key_pair
            .private_key()
            .calculate_signature(&key_pair.public_key.serialize(), &mut self.rng)
            .map_err(|error| OmemoError::Protocol(error.to_string()))?;
        let millis = u64::try_from(now).unwrap_or(0).saturating_mul(1000);
        let record = SignedPreKeyRecord::new(id.into(), Timestamp::from_epoch_millis(millis), &key_pair, &signature);
        let bytes = record.serialize().map_err(protocol_error)?;
        self.store.insert_current_signed_prekey(id, &bytes, now)
    }

    fn refill_prekeys(&mut self) -> Result<bool> {
        let unused = self.store.unused_prekey_count()?;
        if unused >= self.config.prekey_refill_threshold && unused > 0 {
            return Ok(false);
        }
        let missing = self.config.prekey_count.saturating_sub(unused);
        if missing == 0 {
            return Ok(false);
        }
        for id in self.store.allocate_prekey_ids(missing)? {
            let record = PreKeyRecord::new(id.into(), &KeyPair::generate(&mut self.rng));
            let bytes = record.serialize().map_err(protocol_error)?;
            self.store.insert_prekey(id, &bytes)?;
        }
        tracing::debug!(added = missing, "refilled OMEMO prekeys");
        Ok(true)
    }

    // Sending

    pub fn plan(&self, recipients: Vec<(BareJid, Vec<u32>)>, own_devices: Vec<u32>) -> Result<Plan> {
        let mut targets = BTreeSet::new();
        let mut contacts = BTreeSet::new();
        for (jid, devices) in recipients {
            if jid != self.jid {
                contacts.insert(jid.clone());
            }
            targets.extend(devices.into_iter().map(|device_id| DeviceAddress { jid: jid.clone(), device_id }));
        }
        targets.extend(own_devices.into_iter().map(|device_id| DeviceAddress { jid: self.jid.clone(), device_id }));

        let mut plan = Plan {
            ready: Vec::new(),
            need_bundle: Vec::new(),
            skipped: Vec::new(),
            contacts: contacts.into_iter().collect(),
        };
        let now = SystemTime::now();
        for device in targets {
            if device.jid == self.jid && device.device_id == self.device_id {
                continue;
            }
            match self.trust_of(&device)? {
                Some((Trust::Distrusted, _)) => {
                    plan.skipped.push(SkippedDevice { device, reason: SkipReason::Distrusted })
                }
                Some((Trust::Undecided, fingerprint)) => {
                    plan.skipped.push(SkippedDevice { device, reason: SkipReason::Undecided { fingerprint } })
                }
                _ if self.has_usable_session(&device, now)? => plan.ready.push(device),
                _ => plan.need_bundle.push(device),
            }
        }
        Ok(plan)
    }

    fn trust_of(&self, device: &DeviceAddress) -> Result<Option<(Trust, Fingerprint)>> {
        self.store
            .identity(device.jid.as_str(), device.device_id)?
            .map(|row| {
                let identity =
                    IdentityKey::decode(&row.identity_key).map_err(|_| OmemoError::CorruptStore("identity key"))?;
                Ok((row.trust, Fingerprint::of(&identity)))
            })
            .transpose()
    }

    fn has_usable_session(&self, device: &DeviceAddress, now: SystemTime) -> Result<bool> {
        let Some(bytes) = self.store.session(device.jid.as_str(), device.device_id)? else {
            return Ok(false);
        };
        let record = SessionRecord::deserialize(&bytes).map_err(|_| OmemoError::CorruptStore("session"))?;
        // An unacknowledged session older than libsignal's limit can no longer send.
        Ok(record.has_usable_sender_chain(now).unwrap_or(false))
    }

    pub async fn encrypt(
        &mut self,
        plan: Plan,
        fetched: Vec<Fetched>,
        plaintext: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<EncryptOutcome> {
        if plaintext.as_ref().is_some_and(|text| text.len() > self.config.max_payload_bytes) {
            return Err(OmemoError::TooLarge("payload"));
        }
        self.store.begin()?;
        let outcome = self.encrypt_in_transaction(plan, fetched, plaintext).await;
        match outcome {
            // Keep the sessions and identities learned on the way, so new devices show
            // up in `devices()` for the user to decide on.
            Err(error @ (OmemoError::NoUsableDevices { .. } | OmemoError::NoRecipients)) => {
                self.store.commit()?;
                Err(error)
            }
            outcome => self.finish(outcome),
        }
    }

    async fn encrypt_in_transaction(
        &mut self,
        plan: Plan,
        fetched: Vec<Fetched>,
        plaintext: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<EncryptOutcome> {
        let now = SystemTime::now();
        let Plan { mut ready, skipped: mut skipped_devices, contacts, .. } = plan;

        for (device, bundle) in fetched {
            let reason = match bundle {
                Err(message) => Some(SkipReason::FetchFailed(message)),
                Ok(None) => Some(SkipReason::BundleUnavailable),
                Ok(Some(bundle)) => match self.build_session(&device, &bundle, now).await? {
                    Err(reason) => Some(reason),
                    Ok(()) => match self.trust_of(&device)? {
                        Some((trust, _)) if trust.is_trusted() => None,
                        Some((Trust::Undecided, fingerprint)) => Some(SkipReason::Undecided { fingerprint }),
                        _ => Some(SkipReason::Distrusted),
                    },
                },
            };
            match reason {
                None => ready.push(device),
                Some(reason) => skipped_devices.push(SkippedDevice { device, reason }),
            }
        }

        ensure_every_contact_has_a_device(&contacts, &ready, &skipped_devices)?;

        let sealed = payload::seal(plaintext.as_deref().map(Vec::as_slice), &mut self.rng)?;
        let mut keys = Vec::with_capacity(ready.len());
        let mut recipients = Vec::with_capacity(ready.len());
        for device in ready {
            let encrypted = message_encrypt(
                &sealed.key_and_tag,
                &address(&device),
                &mut Sessions(&self.store),
                &mut Identities { store: &self.store, key_pair: &self.key_pair, registration_id: self.registration_id },
                now,
                &mut self.rng,
            )
            .await;
            match encrypted {
                Ok(message) => {
                    keys.push(Key {
                        rid: device.device_id,
                        prekey: message.message_type() == CiphertextMessageType::PreKey,
                        data: message.serialize().to_vec(),
                    });
                    recipients.push(device);
                }
                Err(error) => {
                    let error = protocol_error(error);
                    if matches!(error, OmemoError::Storage(_)) {
                        return Err(error);
                    }
                    tracing::warn!(device = device.device_id, %error, "OMEMO session cannot encrypt");
                    self.store.delete_session(device.jid.as_str(), device.device_id)?;
                    skipped_devices.push(SkippedDevice { device, reason: SkipReason::BrokenSession });
                }
            }
        }
        ensure_every_contact_has_a_device(&contacts, &recipients, &skipped_devices)?;
        if recipients.is_empty() {
            return Err(OmemoError::NoRecipients);
        }

        Ok(EncryptOutcome {
            encrypted: Encrypted {
                header: Header { sid: self.device_id, keys, iv: IV { data: sealed.iv.to_vec() } },
                payload: sealed.ciphertext.map(|data| Payload { data }),
            },
            recipients,
            skipped: skipped_devices,
        })
    }

    /// Builds a session from a fetched bundle. The outer error is fatal, the inner
    /// one only rules out this device.
    async fn build_session(
        &mut self,
        device: &DeviceAddress,
        bundle: &Bundle,
        now: SystemTime,
    ) -> Result<std::result::Result<(), SkipReason>> {
        let prekey_bundle = match bundle::to_prekey_bundle(bundle, device.device_id, &mut self.rng) {
            Ok(prekey_bundle) => prekey_bundle,
            Err(error) => return Ok(Err(SkipReason::InvalidBundle(error.to_string()))),
        };
        let identity = prekey_bundle.identity_key().map_err(|error| OmemoError::Protocol(error.to_string()))?;
        if let Some(stored) = self.store.identity(device.jid.as_str(), device.device_id)?
            && stored.identity_key.as_slice() != identity.serialize().as_ref()
        {
            return Ok(Err(SkipReason::IdentityChanged));
        }

        self.store.savepoint()?;
        let built = process_prekey_bundle(
            &address(device),
            &mut Sessions(&self.store),
            &mut Identities { store: &self.store, key_pair: &self.key_pair, registration_id: self.registration_id },
            &prekey_bundle,
            now,
            &mut self.rng,
            UsePQRatchet::No,
        )
        .await;
        match built {
            Ok(()) => {
                self.store.release_savepoint()?;
                Ok(Ok(()))
            }
            Err(error) => {
                self.store.rollback_to_savepoint()?;
                match protocol_error(error) {
                    error @ OmemoError::Storage(_) => Err(error),
                    error => Ok(Err(SkipReason::InvalidBundle(error.to_string()))),
                }
            }
        }
    }

    /// Forgets the session so the next message builds a fresh one, unless this device
    /// was rebuilt within the cooldown. Returns whether the rebuild should go ahead.
    pub fn prepare_rebuild(&mut self, device: &DeviceAddress) -> Result<bool> {
        let now = Instant::now();
        if let Some(last) = self.last_rebuild.get(device)
            && now.duration_since(*last) < self.config.rebuild_cooldown
        {
            return Ok(false);
        }
        self.store.delete_session(device.jid.as_str(), device.device_id)?;
        self.last_rebuild.insert(device.clone(), now);
        Ok(true)
    }

    // Receiving

    pub async fn decrypt(&mut self, sender: BareJid, encrypted: Encrypted) -> Result<Decrypted> {
        check_limits(&encrypted, &self.config)?;
        let device = DeviceAddress { jid: sender, device_id: encrypted.header.sid };
        if device.jid == self.jid && device.device_id == self.device_id {
            return Err(OmemoError::Malformed("message claims to come from this device"));
        }
        let key =
            encrypted.header.keys.iter().find(|key| key.rid == self.device_id).ok_or(OmemoError::NotForThisDevice)?;
        let incoming = Incoming::parse(key)?;

        self.store.begin()?;
        let outcome = self.decrypt_in_transaction(&device, incoming, &encrypted).await;
        let outcome = self.finish(outcome);
        if let Err(error) = &outcome {
            tracing::debug!(device = device.device_id, %error, "OMEMO message not decrypted");
        }
        outcome
    }

    async fn decrypt_in_transaction(
        &mut self,
        device: &DeviceAddress,
        incoming: Incoming,
        encrypted: &Encrypted,
    ) -> Result<Decrypted> {
        let remote = address(device);
        let new_session = matches!(incoming, Incoming::PreKey(_));
        let (key_material, prekey_consumed) = match incoming {
            Incoming::PreKey(message) => {
                if let Some(stored) = self.store.identity(device.jid.as_str(), device.device_id)?
                    && stored.identity_key.as_slice() != message.identity_key().serialize().as_ref()
                {
                    return Err(OmemoError::IdentityChanged { jid: device.jid.clone(), device_id: device.device_id });
                }
                let mut prekeys = PreKeys::new(&self.store, Some(&remote));
                let key_material = message_decrypt_prekey(
                    &message,
                    &remote,
                    &mut Sessions(&self.store),
                    &mut Identities {
                        store: &self.store,
                        key_pair: &self.key_pair,
                        registration_id: self.registration_id,
                    },
                    &mut prekeys,
                    &SignedPreKeys(&self.store),
                    &mut NoKyberPreKeys,
                    &mut self.rng,
                    UsePQRatchet::No,
                )
                .await
                .map_err(|error| decrypt_error(error, device))?;
                (Zeroizing::new(key_material), prekeys.consumed.get())
            }
            Incoming::Signal(message) => {
                let key_material = message_decrypt_signal(
                    &message,
                    &remote,
                    &mut Sessions(&self.store),
                    &mut Identities {
                        store: &self.store,
                        key_pair: &self.key_pair,
                        registration_id: self.registration_id,
                    },
                    &mut self.rng,
                )
                .await
                .map_err(|error| decrypt_error(error, device))?;
                // The sender has left the prekey stage, so it will not repeat the
                // prekey message: the prekey it used can go.
                self.store.delete_prekeys_used_by(device.jid.as_str(), device.device_id)?;
                (Zeroizing::new(key_material), false)
            }
        };

        let plaintext = match &encrypted.payload {
            Some(payload) => Some(payload::open(&key_material, &encrypted.header.iv.data, &payload.data)?.to_vec()),
            None if key_material.len() >= payload::KEY_LEN => None,
            None => return Err(OmemoError::Malformed("key material length")),
        };

        let (trust, fingerprint) =
            self.trust_of(device)?.ok_or(OmemoError::CorruptStore("identity missing after decryption"))?;
        if prekey_consumed {
            self.refill_prekeys()?;
        }
        Ok(Decrypted {
            plaintext,
            sender_device: device.device_id,
            fingerprint,
            trust,
            new_session,
            republish_bundle: prekey_consumed,
        })
    }

    // Trust

    pub fn devices(&self, jid: &BareJid) -> Result<Vec<DeviceInfo>> {
        self.store
            .identities(jid.as_str())?
            .into_iter()
            .filter(|row| !(*jid == self.jid && row.device_id == self.device_id))
            .map(|row| {
                let identity =
                    IdentityKey::decode(&row.identity_key).map_err(|_| OmemoError::CorruptStore("identity key"))?;
                Ok(DeviceInfo {
                    device_id: row.device_id,
                    fingerprint: Fingerprint::of(&identity),
                    trust: row.trust,
                    has_session: self.store.session(jid.as_str(), row.device_id)?.is_some(),
                })
            })
            .collect()
    }

    /// Sets a device's trust. With `expected`, the change only applies if the device's
    /// fingerprint is the one the user compared.
    pub fn set_trust(&mut self, device: &DeviceAddress, trust: Trust, expected: Option<&Fingerprint>) -> Result<()> {
        let unknown = || OmemoError::UnknownDevice { jid: device.jid.clone(), device_id: device.device_id };
        let (_, fingerprint) = self.trust_of(device)?.ok_or_else(unknown)?;
        if expected.is_some_and(|expected| *expected != fingerprint) {
            return Err(OmemoError::FingerprintMismatch { jid: device.jid.clone(), device_id: device.device_id });
        }
        self.transaction(|engine| {
            let jid = device.jid.as_str();
            if !engine.store.set_trust(jid, device.device_id, trust)? {
                return Err(unknown());
            }
            if trust == Trust::Verified {
                engine.store.end_blind_trust(jid)?;
            }
            Ok(())
        })
    }

    #[cfg(test)]
    pub fn store(&self) -> &Store {
        &self.store
    }
}

fn ensure_every_contact_has_a_device(
    contacts: &[BareJid],
    usable: &[DeviceAddress],
    skipped: &[SkippedDevice],
) -> Result<()> {
    for jid in contacts {
        if !usable.iter().any(|device| device.jid == *jid) {
            return Err(OmemoError::NoUsableDevices {
                jid: jid.clone(),
                skipped: skipped.iter().filter(|skipped| skipped.device.jid == *jid).cloned().collect(),
            });
        }
    }
    Ok(())
}

fn decrypt_error(error: SignalProtocolError, device: &DeviceAddress) -> OmemoError {
    let error = match into_store_error(error) {
        Ok(store_error) => return store_error,
        Err(error) => error,
    };
    let broken = || OmemoError::BrokenSession { jid: device.jid.clone(), device_id: device.device_id };
    match error {
        SignalProtocolError::DuplicatedMessage(..) => OmemoError::Duplicate,
        SignalProtocolError::UntrustedIdentity(_) => {
            OmemoError::IdentityChanged { jid: device.jid.clone(), device_id: device.device_id }
        }
        SignalProtocolError::InvalidMessage(..)
        | SignalProtocolError::SessionNotFound(_)
        | SignalProtocolError::InvalidSessionStructure(_)
        | SignalProtocolError::InvalidPreKeyId
        | SignalProtocolError::InvalidSignedPreKeyId
        | SignalProtocolError::InvalidKyberPreKeyId
        | SignalProtocolError::InvalidState(..) => broken(),
        SignalProtocolError::CiphertextMessageTooShort(_)
        | SignalProtocolError::InvalidProtobufEncoding
        | SignalProtocolError::LegacyCiphertextVersion(_)
        | SignalProtocolError::UnrecognizedCiphertextVersion(_)
        | SignalProtocolError::UnrecognizedMessageVersion(_)
        | SignalProtocolError::NoKeyTypeIdentifier
        | SignalProtocolError::BadKeyType(_)
        | SignalProtocolError::BadKeyLength(..) => OmemoError::Malformed("signal message"),
        other => OmemoError::Protocol(other.to_string()),
    }
}

/// The Signal message in a `<key>` element. Senders are required to flag prekey
/// messages, but the other type is tried too, since nothing is lost by it.
enum Incoming {
    PreKey(PreKeySignalMessage),
    Signal(SignalMessage),
}

impl Incoming {
    fn parse(key: &Key) -> Result<Self> {
        let as_prekey = || PreKeySignalMessage::try_from(key.data.as_slice()).map(Self::PreKey);
        let as_signal = || SignalMessage::try_from(key.data.as_slice()).map(Self::Signal);
        let parsed =
            if key.prekey { as_prekey().or_else(|_| as_signal()) } else { as_signal().or_else(|_| as_prekey()) };
        parsed.map_err(|_| OmemoError::Malformed("signal message"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jid(text: &str) -> BareJid {
        BareJid::new(text).expect("valid jid")
    }

    fn engine(config: OmemoConfig) -> Engine {
        Engine::open(&StoreLocation::InMemory, &jid("alice@example.org"), config).expect("opens")
    }

    #[test]
    fn a_new_store_is_ready_to_publish() {
        let engine = engine(OmemoConfig::default());
        let bundle = engine.own_bundle().expect("bundle");
        assert_eq!(bundle.prekeys.map(|list| list.keys.len()), Some(100));
        assert!((1..=MAX_DEVICE_ID).contains(&engine.device_id()));
    }

    #[test]
    fn maintenance_rotates_when_due_and_drops_expired_signed_prekeys() {
        let mut engine = engine(OmemoConfig {
            signed_prekey_rotation: Duration::ZERO,
            signed_prekey_grace: Duration::ZERO,
            ..OmemoConfig::default()
        });
        let before = engine.own_bundle().expect("bundle").signed_pre_key_public;
        assert!(engine.maintain().expect("maintains"));
        let after = engine.own_bundle().expect("bundle").signed_pre_key_public;
        assert_ne!(before, after);
        assert_eq!(engine.store().signed_prekey_count().expect("counts"), 1);
    }

    #[test]
    fn maintenance_is_a_no_op_when_nothing_is_due() {
        let mut engine = engine(OmemoConfig::default());
        assert!(!engine.maintain().expect("maintains"));
        assert_eq!(engine.store().prekey_count().expect("counts"), 100);
    }

    #[test]
    fn reopening_a_store_for_another_account_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let location = StoreLocation::Path(dir.path().join("omemo.sqlite3"));
        drop(Engine::open(&location, &jid("alice@example.org"), OmemoConfig::default()));
        assert!(matches!(
            Engine::open(&location, &jid("mallory@example.org"), OmemoConfig::default()),
            Err(OmemoError::AccountMismatch { .. })
        ));
    }
}
