//! The OMEMO state machine. Runs on the engine thread only: libsignal's stores are
//! not `Send`, and one thread owning the database serializes every ratchet update.
//!
//! OMEMO 0.3 goes through libsignal; OMEMO 2's sessions are in [`crate::v2`]. Both share
//! the account's identity key, device id and trust store.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::time::{Duration, Instant, SystemTime};

use libsignal_protocol::{
    CiphertextMessageType, GenericSignedPreKey, IdentityKey, IdentityKeyPair, KeyPair, PreKeyRecord,
    PreKeySignalMessage, ProtocolAddress, SessionRecord, SignalMessage, SignalProtocolError, SignedPreKeyRecord,
    Timestamp, UsePQRatchet, message_decrypt_prekey, message_decrypt_signal, message_encrypt, process_prekey_bundle,
};
use lru::LruCache;
use rand::rngs::OsRng;
use rand::{Rng, TryRngCore, rand_core::UnwrapErr};
use tokio::sync::oneshot;
use xmpp_parsers::jid::BareJid;
use xmpp_parsers::legacy_omemo::{Bundle, Encrypted, Header, IV, Key, Payload};
use zeroize::Zeroizing;

use crate::Version;
use crate::bundle;
use crate::config::OmemoConfig;
use crate::decrypt::{Decrypted, check_limits};
use crate::encrypt::{DeviceAddress, Outcome, Recipients, SkipReason, SkippedDevice};
use crate::error::{OmemoError, Result};
use crate::payload;
use crate::signal_store::{Identities, NoKyberPreKeys, PreKeys, Sessions, SignedPreKeys, into_store_error};
use crate::store::{AccountRow, Store, StoreLocation, unix_now};
use crate::trust::{Fingerprint, Trust};
use crate::v2;
use crate::v2::keys::OwnIdentity;

/// OMEMO device ids are random 31-bit numbers, never 0.
const MAX_DEVICE_ID: u32 = 0x7FFF_FFFF;
/// libsignal's registration ids are 14-bit; OMEMO never sends them.
const MAX_REGISTRATION_ID: u32 = 16380;
/// The first message on a receiving chain with this counter or higher gets an empty
/// message back, so the sender's ratchet moves on (XEP-0384 v0.9 §6.3). OMEMO 0.3 sessions
/// get the same.
pub(crate) const HEARTBEAT_COUNTER: u32 = 53;
/// How many devices and accounts the engine remembers recent rebuilds, heartbeats and new
/// sessions of. Older ones are forgotten first.
const RECENT: NonZeroUsize = NonZeroUsize::new(1024).expect("not zero");

/// How often something happened for one account in the current window.
#[derive(Debug, Clone, Copy)]
struct Window {
    start: Instant,
    count: u32,
}

/// Counts one more event for `key` and says whether it is within `limit` per `window`.
fn within_limit<K: std::hash::Hash + Eq>(
    windows: &mut LruCache<K, Window>,
    key: K,
    limit: u32,
    window: Duration,
    now: Instant,
) -> bool {
    let current = windows.get_or_insert_mut(key, || Window { start: now, count: 0 });
    if now.duration_since(current.start) >= window {
        *current = Window { start: now, count: 0 };
    }
    if current.count >= limit {
        return false;
    }
    current.count += 1;
    true
}

/// The devices an outgoing message is for, sorted out before bundles are fetched.
#[derive(Debug)]
pub(crate) struct Plan {
    ready: Vec<(DeviceAddress, Version)>,
    pub need_bundle: Vec<(DeviceAddress, Version)>,
    skipped: Vec<SkippedDevice>,
    /// Recipients other than ourselves; each must end up with at least one device.
    contacts: Vec<BareJid>,
}

/// A bundle in either version's form.
#[derive(Debug, Clone)]
pub(crate) enum AnyBundle {
    V03(Bundle),
    V2(v2::Bundle),
}

pub(crate) type Fetched = (DeviceAddress, Version, std::result::Result<Option<AnyBundle>, String>);

/// A device as listed to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The OMEMO device id.
    pub device_id: u32,
    /// What the user compares. One identity key is one fingerprint, whichever OMEMO version
    /// the device uses.
    pub fingerprint: Fingerprint,
    /// The user's decision so far.
    pub trust: Trust,
    /// Whether a session exists, i.e. messages have been exchanged.
    pub has_session: bool,
    /// The versions a session exists in.
    pub session_versions: Vec<Version>,
}

/// An outgoing message's payloads: the OMEMO 0.3 body and the OMEMO 2 SCE envelope.
pub(crate) type Plaintexts = (Zeroizing<Vec<u8>>, Zeroizing<Vec<u8>>);

/// The payload of an outgoing message, sealed once per version it goes out in.
struct Sealed {
    v03: Option<payload::Sealed>,
    v2: Option<v2::Sealed>,
}

pub(crate) struct Engine {
    pub(crate) store: Store,
    pub(crate) jid: BareJid,
    pub(crate) device_id: u32,
    registration_id: u32,
    pub(crate) key_pair: IdentityKeyPair,
    pub(crate) own: OwnIdentity,
    pub(crate) config: OmemoConfig,
    pub(crate) rng: UnwrapErr<OsRng>,
    last_rebuild: LruCache<(DeviceAddress, Version), Instant>,
    /// The ratchet key each device's last heartbeat answered, so one is sent per chain.
    heartbeats: LruCache<(DeviceAddress, Version), Vec<u8>>,
    new_sessions: LruCache<BareJid, Window>,
    rebuilds: LruCache<BareJid, Window>,
    /// OMEMO 0.3 sessions to build anew from the device's bundle on the next message. The old
    /// session is archived rather than deleted, so messages still on their way under it decrypt.
    rebuilding: LruCache<DeviceAddress, ()>,
    shutdown: Option<oneshot::Sender<()>>,
}

fn seconds(duration: Duration) -> i64 {
    i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
}

fn address(device: &DeviceAddress) -> ProtocolAddress {
    ProtocolAddress::new(device.jid.to_string(), device.device_id.into())
}

pub(crate) fn protocol_error(error: SignalProtocolError) -> OmemoError {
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
        let own = OwnIdentity::new(&key_pair)?;
        let mut engine = Self {
            store,
            jid: jid.clone(),
            device_id: account.device_id,
            registration_id: account.registration_id,
            key_pair,
            own,
            config,
            rng,
            last_rebuild: LruCache::new(RECENT),
            heartbeats: LruCache::new(RECENT),
            new_sessions: LruCache::new(RECENT),
            rebuilds: LruCache::new(RECENT),
            rebuilding: LruCache::new(RECENT),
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
    pub(crate) fn transaction<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.store.begin()?;
        let outcome = work(self);
        self.finish(outcome)
    }

    pub(crate) fn finish<T>(&self, outcome: Result<T>) -> Result<T> {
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

    pub(crate) fn current_signed_prekey(&self, version: Version) -> Result<SignedPreKeyRecord> {
        let signed = self.store.current_signed_prekey(version)?.ok_or(OmemoError::CorruptStore("no signed prekey"))?;
        SignedPreKeyRecord::deserialize(&signed.record).map_err(|_| OmemoError::CorruptStore("signed prekey"))
    }

    pub(crate) fn unused_prekeys(&self, version: Version) -> Result<Vec<PreKeyRecord>> {
        self.store
            .unused_prekeys(version)?
            .iter()
            .map(|bytes| PreKeyRecord::deserialize(bytes).map_err(|_| OmemoError::CorruptStore("prekey")))
            .collect()
    }

    pub fn own_bundle(&self) -> Result<Bundle> {
        let signed = self.current_signed_prekey(Version::V03)?;
        bundle::own_bundle(self.key_pair.identity_key(), &signed, &self.unused_prekeys(Version::V03)?)
    }

    /// Rotates the signed prekeys when due, drops expired keys and refills the one-time
    /// prekeys, for both versions. Returns which published bundles have to be replaced.
    pub fn maintain(&mut self) -> Result<Vec<Version>> {
        self.transaction(|engine| {
            let now = unix_now();
            let mut changed = Vec::new();
            for version in [Version::V03, Version::V2] {
                let rotation_due = match engine.store.current_signed_prekey(version)? {
                    None => true,
                    Some(current) => {
                        now.saturating_sub(current.created_at) >= seconds(engine.config.signed_prekey_rotation)
                    }
                };
                let mut bundle_changed = false;
                if rotation_due {
                    engine.generate_signed_prekey(now, version)?;
                    bundle_changed = true;
                }
                bundle_changed |= engine.refill_prekeys(version)?;
                if bundle_changed {
                    changed.push(version);
                }
            }
            engine.store.delete_signed_prekeys_superseded_before(
                now.saturating_sub(seconds(engine.config.signed_prekey_grace)),
            )?;
            engine.store.delete_prekeys_used_before(now.saturating_sub(seconds(engine.config.used_prekey_grace)))?;
            Ok(changed)
        })
    }

    pub fn rotate_signed_prekey(&mut self) -> Result<()> {
        self.transaction(|engine| {
            engine.generate_signed_prekey(unix_now(), Version::V03)?;
            engine.generate_signed_prekey(unix_now(), Version::V2)
        })
    }

    fn generate_signed_prekey(&mut self, now: i64, version: Version) -> Result<()> {
        let id = self.store.allocate_signed_prekey_id()?;
        let key_pair = KeyPair::generate(&mut self.rng);
        let signature = match version {
            // OMEMO 0.3 signs the serialized key (type byte and key) with XEdDSA.
            Version::V03 => self
                .key_pair
                .private_key()
                .calculate_signature(&key_pair.public_key.serialize(), &mut self.rng)
                .map_err(|error| OmemoError::Protocol(error.to_string()))?
                .to_vec(),
            // OMEMO 2 signs the bare 32 key bytes with Ed25519.
            Version::V2 => {
                v2::keys::sign(&self.key_pair, &self.own, key_pair.public_key.public_key_bytes(), &mut self.rng)?
                    .to_vec()
            }
        };
        let millis = u64::try_from(now).unwrap_or(0).saturating_mul(1000);
        let record = SignedPreKeyRecord::new(id.into(), Timestamp::from_epoch_millis(millis), &key_pair, &signature);
        let bytes = record.serialize().map_err(protocol_error)?;
        self.store.insert_current_signed_prekey(id, &bytes, now, version)
    }

    pub(crate) fn refill_prekeys(&mut self, version: Version) -> Result<bool> {
        let unused = self.store.unused_prekey_count(version)?;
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
            self.store.insert_prekey(id, &bytes, version)?;
        }
        tracing::debug!(added = missing, ?version, "refilled OMEMO prekeys");
        Ok(true)
    }

    // Sending

    pub fn plan(&self, recipients: Recipients) -> Result<Plan> {
        let mut targets: BTreeMap<DeviceAddress, Version> = BTreeMap::new();
        let mut contacts = BTreeSet::new();
        // A device listed for both versions gets OMEMO 2.
        for (version, accounts) in [(Version::V03, recipients.v03), (Version::V2, recipients.v2)] {
            for (jid, devices) in accounts {
                if jid != self.jid {
                    contacts.insert(jid.clone());
                }
                for device_id in devices {
                    targets.insert(DeviceAddress { jid: jid.clone(), device_id }, version);
                }
            }
        }

        let mut plan = Plan {
            ready: Vec::new(),
            need_bundle: Vec::new(),
            skipped: Vec::new(),
            contacts: contacts.into_iter().collect(),
        };
        let now = SystemTime::now();
        for (device, version) in targets {
            if device.jid == self.jid && device.device_id == self.device_id {
                continue;
            }
            if version == Version::V03 && self.store.omemo2_mark(device.jid.as_str(), device.device_id)?.is_some() {
                plan.skipped.push(SkippedDevice { device, version, reason: SkipReason::SpeaksOmemo2 });
                continue;
            }
            match self.trust_of(&device)? {
                Some((Trust::Distrusted, _)) => {
                    plan.skipped.push(SkippedDevice { device, version, reason: SkipReason::Distrusted })
                }
                Some((Trust::Undecided, fingerprint)) => {
                    plan.skipped.push(SkippedDevice { device, version, reason: SkipReason::Undecided { fingerprint } })
                }
                _ if version == Version::V03 && self.rebuilding.contains(&device) => {
                    plan.need_bundle.push((device, version))
                }
                _ if self.has_usable_session(&device, version, now)? => plan.ready.push((device, version)),
                _ => plan.need_bundle.push((device, version)),
            }
        }
        Ok(plan)
    }

    pub(crate) fn trust_of(&self, device: &DeviceAddress) -> Result<Option<(Trust, Fingerprint)>> {
        self.store
            .identity(device.jid.as_str(), device.device_id)?
            .map(|row| {
                let identity =
                    IdentityKey::decode(&row.identity_key).map_err(|_| OmemoError::CorruptStore("identity key"))?;
                Ok((row.trust, Fingerprint::of(&identity)))
            })
            .transpose()
    }

    fn has_usable_session(&self, device: &DeviceAddress, version: Version, now: SystemTime) -> Result<bool> {
        if version == Version::V2 {
            return Ok(self.store.session_v2(device.jid.as_str(), device.device_id)?.is_some());
        }
        let Some(bytes) = self.store.session(device.jid.as_str(), device.device_id)? else {
            return Ok(false);
        };
        let Ok(record) = SessionRecord::deserialize(&bytes) else {
            // Unreadable: a fresh session replaces it, rather than every message failing on it.
            tracing::warn!(device = device.device_id, "dropping an unreadable OMEMO session");
            self.store.delete_session(device.jid.as_str(), device.device_id)?;
            return Ok(false);
        };
        // An unacknowledged session older than libsignal's limit can no longer send.
        Ok(record.has_usable_sender_chain(now).unwrap_or(false))
    }

    /// Encrypts for a plan. `plaintexts` holds the OMEMO 0.3 and OMEMO 2 payloads (a body,
    /// and an SCE envelope); `None` makes key-transport and empty messages.
    pub async fn encrypt(
        &mut self,
        plan: Plan,
        fetched: Vec<Fetched>,
        plaintexts: Option<Plaintexts>,
    ) -> Result<Outcome> {
        if plaintexts.as_ref().is_some_and(|(v03, v2)| v03.len().max(v2.len()) > self.config.max_payload_bytes) {
            return Err(OmemoError::TooLarge("payload"));
        }
        self.store.begin()?;
        let outcome = self.encrypt_in_transaction(plan, fetched, plaintexts).await;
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
        plaintexts: Option<Plaintexts>,
    ) -> Result<Outcome> {
        let now = SystemTime::now();
        let Plan { mut ready, skipped: mut skipped_devices, contacts, .. } = plan;

        for (device, version, bundle) in fetched {
            let reason = match bundle {
                Err(message) => Some(SkipReason::FetchFailed(message)),
                Ok(None) => Some(SkipReason::BundleUnavailable),
                Ok(Some(bundle)) => {
                    let built = match (&bundle, version) {
                        (AnyBundle::V03(bundle), Version::V03) => {
                            let built = self.build_session(&device, bundle, now).await?;
                            if built.is_ok() {
                                self.rebuilding.pop(&device);
                            }
                            built
                        }
                        (AnyBundle::V2(bundle), Version::V2) => self.build_session_v2(&device, bundle)?,
                        _ => Err(SkipReason::InvalidBundle("bundle of the other OMEMO version".to_owned())),
                    };
                    match built {
                        Err(reason) => Some(reason),
                        Ok(()) => match self.trust_of(&device)? {
                            Some((trust, _)) if trust.is_trusted() => None,
                            Some((Trust::Undecided, fingerprint)) => Some(SkipReason::Undecided { fingerprint }),
                            _ => Some(SkipReason::Distrusted),
                        },
                    }
                }
            };
            match reason {
                None => ready.push((device, version)),
                Some(reason) => skipped_devices.push(SkippedDevice { device, version, reason }),
            }
        }

        let usable: Vec<DeviceAddress> = ready.iter().map(|(device, _)| device.clone()).collect();
        ensure_every_contact_has_a_device(&contacts, &usable, &skipped_devices)?;

        let wants = |version| ready.iter().any(|(_, v)| *v == version);
        let sealed = Sealed {
            v03: if wants(Version::V03) {
                Some(payload::seal(plaintexts.as_ref().map(|(v03, _)| v03.as_slice()), &mut self.rng)?)
            } else {
                None
            },
            v2: if wants(Version::V2) {
                Some(v2::seal(plaintexts.as_ref().map(|(_, v2)| v2.as_slice()), &mut self.rng))
            } else {
                None
            },
        };

        let mut v03_keys = Vec::new();
        let mut v2_keys: Vec<v2::Keys> = Vec::new();
        let mut recipients = Vec::with_capacity(ready.len());
        for (device, version) in ready {
            let encrypted = match (version, &sealed) {
                (Version::V03, Sealed { v03: Some(sealed), .. }) => {
                    self.encrypt_key_v03(&device, &sealed.key_and_tag, now).await.map(|key| v03_keys.push(key))
                }
                (Version::V2, Sealed { v2: Some((key_material, _)), .. }) => {
                    self.encrypt_key_v2(&device, key_material).map(|key| v2::push_key(&mut v2_keys, &device.jid, key))
                }
                _ => Err(OmemoError::Protocol("no payload sealed for the device's version".to_owned())),
            };
            match encrypted {
                Ok(()) => recipients.push((device, version)),
                Err(error @ (OmemoError::Storage(_) | OmemoError::CorruptStore(_))) => return Err(error),
                Err(error) => {
                    tracing::warn!(device = device.device_id, %error, "OMEMO session cannot encrypt");
                    match version {
                        Version::V03 => self.store.delete_session(device.jid.as_str(), device.device_id)?,
                        Version::V2 => self.store.delete_session_v2(device.jid.as_str(), device.device_id)?,
                    }
                    skipped_devices.push(SkippedDevice { device, version, reason: SkipReason::BrokenSession });
                }
            }
        }
        let usable: Vec<DeviceAddress> = recipients.iter().map(|(device, _)| device.clone()).collect();
        ensure_every_contact_has_a_device(&contacts, &usable, &skipped_devices)?;
        if recipients.is_empty() {
            return Err(OmemoError::NoRecipients);
        }

        let Sealed { v03, v2 } = sealed;
        Ok(Outcome {
            v03: v03.filter(|_| !v03_keys.is_empty()).map(|sealed| Encrypted {
                header: Header { sid: self.device_id, keys: v03_keys, iv: IV { data: sealed.iv.to_vec() } },
                payload: sealed.ciphertext.map(|data| Payload { data }),
            }),
            v2: v2.filter(|_| !v2_keys.is_empty()).map(|(_, payload)| v2::Encrypted {
                sid: self.device_id,
                keys: v2_keys,
                payload,
            }),
            recipients,
            skipped: skipped_devices,
        })
    }

    async fn encrypt_key_v03(&mut self, device: &DeviceAddress, key_and_tag: &[u8], now: SystemTime) -> Result<Key> {
        let message = message_encrypt(
            key_and_tag,
            &address(device),
            &mut Sessions(&self.store),
            &mut Identities {
                store: &self.store,
                key_pair: &self.key_pair,
                registration_id: self.registration_id,
                max_devices: self.config.max_devices_per_account,
            },
            now,
            &mut self.rng,
        )
        .await
        .map_err(protocol_error)?;
        Ok(Key {
            rid: device.device_id,
            prekey: message.message_type() == CiphertextMessageType::PreKey,
            data: message.serialize().to_vec(),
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
            &mut Identities {
                store: &self.store,
                key_pair: &self.key_pair,
                registration_id: self.registration_id,
                max_devices: self.config.max_devices_per_account,
            },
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

    /// Has the next message build a fresh session, unless this device was rebuilt within the
    /// cooldown. Returns whether the rebuild should go ahead. An OMEMO 0.3 session is kept as
    /// an archived state of the new one: deleting it made every message the other device had
    /// already sent under it undecryptable, and each of those asked for another rebuild.
    pub fn prepare_rebuild(&mut self, device: &DeviceAddress, version: Version) -> Result<bool> {
        let now = Instant::now();
        let key = (device.clone(), version);
        if let Some(last) = self.last_rebuild.get(&key)
            && now.duration_since(*last) < self.config.rebuild_cooldown
        {
            return Ok(false);
        }
        let (limit, window) = (self.config.max_rebuilds_per_account, self.config.rate_window);
        if !within_limit(&mut self.rebuilds, device.jid.clone(), limit, window, now) {
            tracing::info!(device = device.device_id, "too many OMEMO session rebuilds for one account");
            return Ok(false);
        }
        match version {
            Version::V03 => {
                self.rebuilding.put(device.clone(), ());
            }
            Version::V2 => self.store.delete_session_v2(device.jid.as_str(), device.device_id)?,
        }
        self.last_rebuild.put(key, now);
        Ok(true)
    }

    /// Whether the message just decrypted should be answered with an empty message: the
    /// first one on a chain whose counter reached [`HEARTBEAT_COUNTER`].
    pub(crate) fn heartbeat_due(
        &mut self,
        device: &DeviceAddress,
        version: Version,
        counter: u32,
        ratchet: &[u8],
    ) -> bool {
        if counter < HEARTBEAT_COUNTER {
            return false;
        }
        let key = (device.clone(), version);
        if self.heartbeats.get(&key).is_some_and(|answered| answered.as_slice() == ratchet) {
            return false;
        }
        self.heartbeats.put(key, ratchet.to_vec());
        true
    }

    /// Counts a session a device of `jid` just started with us. Fails when that account started
    /// too many lately: the key exchange is refused, and its transaction rolled back.
    pub(crate) fn admit_new_session(&mut self, jid: &BareJid) -> Result<()> {
        let (limit, window) = (self.config.max_new_sessions_per_account, self.config.rate_window);
        if within_limit(&mut self.new_sessions, jid.clone(), limit, window, Instant::now()) {
            Ok(())
        } else {
            Err(OmemoError::RateLimited { jid: jid.clone() })
        }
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
        if self.store.omemo2_mark(device.jid.as_str(), device.device_id)? == Some(true) {
            return Err(OmemoError::Downgrade { jid: device.jid.clone(), device_id: device.device_id });
        }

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
        let (counter, ratchet) = match &incoming {
            Incoming::PreKey(message) => (message.message().counter(), message.message().sender_ratchet_key()),
            Incoming::Signal(message) => (message.counter(), message.sender_ratchet_key()),
        };
        let ratchet = ratchet.serialize().to_vec();
        let mut new_device = false;
        let (key_material, prekey_consumed) = match incoming {
            Incoming::PreKey(message) => {
                match self.store.identity(device.jid.as_str(), device.device_id)? {
                    Some(stored) if stored.identity_key.as_slice() != message.identity_key().serialize().as_ref() => {
                        return Err(OmemoError::IdentityChanged {
                            jid: device.jid.clone(),
                            device_id: device.device_id,
                        });
                    }
                    Some(_) => {}
                    None => new_device = true,
                }
                let base_key = message.base_key().serialize();
                let mut prekeys = PreKeys::new(&self.store, Some((&remote, &base_key)));
                let key_material = message_decrypt_prekey(
                    &message,
                    &remote,
                    &mut Sessions(&self.store),
                    &mut Identities {
                        store: &self.store,
                        key_pair: &self.key_pair,
                        registration_id: self.registration_id,
                        max_devices: self.config.max_devices_per_account,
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
                        max_devices: self.config.max_devices_per_account,
                    },
                    &mut self.rng,
                )
                .await
                .map_err(|error| decrypt_error(error, device))?;
                // The sender has left the prekey stage, so it will not repeat the
                // prekey message: the prekey it used can go.
                self.store.delete_prekeys_used_by(device.jid.as_str(), device.device_id, Version::V03)?;
                (Zeroizing::new(key_material), false)
            }
        };

        let plaintext = match &encrypted.payload {
            Some(payload) => Some(payload::open(&key_material, &encrypted.header.iv.data, &payload.data)?.to_vec()),
            None if key_material.len() >= payload::KEY_LEN => None,
            None => return Err(OmemoError::Malformed("key material length")),
        };

        if prekey_consumed || new_device {
            self.admit_new_session(&device.jid)?;
        }
        let (trust, fingerprint) =
            self.trust_of(device)?.ok_or(OmemoError::CorruptStore("identity missing after decryption"))?;
        if prekey_consumed {
            self.refill_prekeys(Version::V03)?;
        }
        let heartbeat = self.heartbeat_due(device, Version::V03, counter, &ratchet);
        Ok(Decrypted {
            plaintext,
            version: Version::V03,
            sender_device: device.device_id,
            fingerprint,
            trust,
            new_session,
            republish_bundle: prekey_consumed,
            needs_reply: new_session || heartbeat,
        })
    }

    /// Remembers that these devices of `jid` are in its OMEMO 2 device list.
    pub fn note_omemo2_devices(&mut self, jid: &BareJid, device_ids: &[u32]) -> Result<()> {
        self.transaction(|engine| {
            let now = unix_now();
            for &device_id in device_ids {
                engine.store.mark_omemo2(jid.as_str(), device_id, false, now)?;
            }
            Ok(())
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
                let mut session_versions = Vec::new();
                if self.store.session(jid.as_str(), row.device_id)?.is_some() {
                    session_versions.push(Version::V03);
                }
                if self.store.session_v2(jid.as_str(), row.device_id)?.is_some() {
                    session_versions.push(Version::V2);
                }
                Ok(DeviceInfo {
                    device_id: row.device_id,
                    fingerprint: Fingerprint::of(&identity),
                    trust: row.trust,
                    has_session: !session_versions.is_empty(),
                    session_versions,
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

pub(crate) fn ensure_every_contact_has_a_device(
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
    fn a_new_store_is_ready_to_publish_both_versions() {
        let engine = engine(OmemoConfig::default());
        let bundle = engine.own_bundle().expect("bundle");
        assert_eq!(bundle.prekeys.map(|list| list.keys.len()), Some(100));
        let bundle = engine.own_bundle_v2().expect("bundle");
        assert_eq!(bundle.prekeys.len(), 100);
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
        let before_v2 = engine.own_bundle_v2().expect("bundle").spk;
        assert_eq!(engine.maintain().expect("maintains"), vec![Version::V03, Version::V2]);
        assert_ne!(before, engine.own_bundle().expect("bundle").signed_pre_key_public);
        assert_ne!(before_v2, engine.own_bundle_v2().expect("bundle").spk);
        assert_eq!(engine.store().signed_prekey_count().expect("counts"), 2);
    }

    #[test]
    fn maintenance_is_a_no_op_when_nothing_is_due() {
        let mut engine = engine(OmemoConfig::default());
        assert!(engine.maintain().expect("maintains").is_empty());
        assert_eq!(engine.store().prekey_count(Version::V03).expect("counts"), 100);
        assert_eq!(engine.store().prekey_count(Version::V2).expect("counts"), 100);
    }

    #[tokio::test]
    async fn an_unreadable_session_is_dropped_instead_of_failing_every_message() {
        let mut engine = engine(OmemoConfig::default());
        let bob = jid("bob@example.net");
        engine.store().store_session("bob@example.net", 5, b"not a session").expect("stores");
        engine.store().store_session_v2("bob@example.net", 6, b"not a session").expect("stores");
        let recipients = Recipients { v03: vec![(bob.clone(), vec![5])], v2: vec![(bob.clone(), vec![6])] };
        let plan = engine.plan(recipients).expect("plans around the broken 0.3 session");
        assert_eq!(engine.store().session("bob@example.net", 5).expect("reads"), None);
        let plaintexts = (Zeroizing::new(b"hi".to_vec()), Zeroizing::new(b"hi".to_vec()));
        let outcome = engine.encrypt(plan, Vec::new(), Some(plaintexts)).await;
        assert!(matches!(outcome, Err(OmemoError::NoUsableDevices { .. })), "{outcome:?}");
        assert_eq!(engine.store().session_v2("bob@example.net", 6).expect("reads"), None);
    }

    #[test]
    fn what_the_engine_remembers_per_device_stays_bounded() {
        let mut engine = engine(OmemoConfig::default());
        for n in 0..3000u32 {
            let device = DeviceAddress { jid: jid(&format!("user{n}@example.net")), device_id: n + 1 };
            assert!(engine.prepare_rebuild(&device, Version::V2).expect("prepares"));
            assert!(engine.heartbeat_due(&device, Version::V2, HEARTBEAT_COUNTER, &n.to_be_bytes()));
        }
        assert_eq!(engine.last_rebuild.len(), RECENT.get());
        assert_eq!(engine.heartbeats.len(), RECENT.get());
        assert_eq!(engine.rebuilds.len(), RECENT.get());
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
