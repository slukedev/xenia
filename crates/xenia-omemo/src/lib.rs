//! OMEMO end-to-end encryption in both versions in use: OMEMO 2 (XEP-0384 version 0.8 and
//! later, namespace `urn:xmpp:omemo:2`, see [`v2`]) and OMEMO 0.3 (XEP-0384 version 0.3,
//! namespace `eu.siacs.conversations.axolotl`), the version Conversations, Monal and Dino
//! speak. Gajim speaks both.
//!
//! Both versions share the device id, the identity key (so a device has one fingerprint)
//! and the trust store; each has its own prekeys, signed prekeys and sessions.
//!
//! The crate knows nothing about the XMPP connection. The XMPP layer
//!
//! * publishes [`Omemo::own_bundle`] and [`Omemo::own_bundle_v2`] and both device lists
//!   ([`Omemo::own_device_list_update`], [`Omemo::own_device_list_update_v2`]) after login,
//!   and again whenever [`Decrypted::republish_bundle`] or [`Omemo::maintain`] says so;
//! * picks the version for each device and passes them to [`Omemo::encrypt_message`],
//!   fetching bundles for it through a [`BundleFetcher`];
//! * hands received `<encrypted>` elements to [`Omemo::decrypt`] or [`Omemo::decrypt_v2`],
//!   answers [`Decrypted::needs_reply`] with [`Omemo::encrypt_empty`], and on
//!   [`OmemoError::BrokenSession`] sends what [`Omemo::rebuild`] returns.
//!
//! OMEMO 0.3's Signal protocol is libsignal's (`third_party/libsignal`). All crypto runs
//! on one dedicated thread that owns the account's SQLite store; [`Omemo`] is a cheap,
//! cloneable, `Send + Sync` handle to it.

mod bundle;
mod config;
mod decrypt;
mod encrypt;
mod engine;
mod error;
mod payload;
pub mod sce;
mod signal_store;
mod store;
mod trust;
pub mod v2;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::future::join_all;
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

pub use config::OmemoConfig;
pub use decrypt::{Decrypted, parse_encrypted};
pub use encrypt::{
    BundleFetcher, DeviceAddress, EncryptOutcome, FetchError, Outcome, Recipients, SkipReason, SkippedDevice,
};
pub use engine::DeviceInfo;
pub use error::{OmemoError, Result};
pub use store::StoreLocation;
pub use trust::{Fingerprint, Trust};
pub use xmpp_parsers::jid::BareJid;
pub use xmpp_parsers::legacy_omemo::{Bundle, Device, DeviceList, Encrypted};

use engine::{AnyBundle, Engine};

/// An OMEMO version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Version {
    /// OMEMO 0.3, namespace `eu.siacs.conversations.axolotl`.
    V03,
    /// OMEMO 2, namespace `urn:xmpp:omemo:2`.
    V2,
}

impl Version {
    pub(crate) fn to_db(self) -> i64 {
        match self {
            Self::V03 => 0,
            Self::V2 => 2,
        }
    }

    /// The namespace of its elements.
    pub fn namespace(self) -> &'static str {
        match self {
            Self::V03 => "eu.siacs.conversations.axolotl",
            Self::V2 => v2::NS,
        }
    }
}

/// The PEP node a device list is published on.
pub const DEVICE_LIST_NODE: &str = "eu.siacs.conversations.axolotl.devicelist";

/// The PEP node a device's bundle is published on.
pub fn bundle_node(device_id: u32) -> String {
    format!("eu.siacs.conversations.axolotl.bundles:{device_id}")
}

type Job = Box<dyn for<'a> FnOnce(&'a mut Engine) -> Pin<Box<dyn Future<Output = ()> + 'a>> + Send>;

/// How many requests may queue up for the engine thread before callers wait.
const QUEUE_DEPTH: usize = 64;

/// One account's OMEMO engine.
#[derive(Clone)]
pub struct Omemo {
    inner: Arc<Inner>,
}

struct Inner {
    jobs: mpsc::Sender<Job>,
    jid: BareJid,
    device_id: u32,
    created_at: Option<i64>,
    config: OmemoConfig,
}

impl std::fmt::Debug for Omemo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Omemo")
            .field("jid", &self.inner.jid)
            .field("device_id", &self.inner.device_id)
            .finish_non_exhaustive()
    }
}

impl Omemo {
    /// Opens (or creates) the account's store with the default configuration.
    ///
    /// A new store gets a random device id, an identity key, a signed prekey and the
    /// one-time prekeys; an existing one is checked to belong to `own_jid`.
    pub async fn open(location: impl Into<StoreLocation>, own_jid: BareJid) -> Result<Self> {
        Self::open_with_config(location, own_jid, OmemoConfig::default()).await
    }

    /// Like [`Omemo::open`], with custom tunables.
    pub async fn open_with_config(
        location: impl Into<StoreLocation>,
        own_jid: BareJid,
        config: OmemoConfig,
    ) -> Result<Self> {
        let location = location.into();
        let (jobs, mut queue) = mpsc::channel::<Job>(QUEUE_DEPTH);
        let (opened, opening) = oneshot::channel();
        let engine_jid = own_jid.clone();
        let engine_config = config.clone();
        std::thread::Builder::new()
            .name("xenia-omemo".to_owned())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread().build() {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = opened.send(Err(OmemoError::Spawn(error)));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let mut engine = match Engine::open(&location, &engine_jid, engine_config) {
                        Ok(engine) => engine,
                        Err(error) => {
                            let _ = opened.send(Err(error));
                            return;
                        }
                    };
                    let created_at = match engine.store.created_at() {
                        Ok(created_at) => created_at,
                        Err(error) => {
                            let _ = opened.send(Err(error));
                            return;
                        }
                    };
                    if opened.send(Ok((engine.device_id(), created_at))).is_err() {
                        return;
                    }
                    while let Some(job) = queue.recv().await {
                        job(&mut engine).await;
                        if engine.is_shutting_down() {
                            break;
                        }
                    }
                    drop(queue);
                    engine.close();
                });
            })
            .map_err(OmemoError::Spawn)?;
        let (device_id, created_at) = opening.await.map_err(|_| OmemoError::Closed)??;
        Ok(Self { inner: Arc::new(Inner { jobs, jid: own_jid, device_id, created_at, config }) })
    }

    /// Runs `work` on the engine thread and waits for its result.
    async fn call<T, F>(&self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(&'a mut Engine) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>> + Send + 'static,
    {
        let (reply, result) = oneshot::channel();
        let job: Job = Box::new(move |engine| {
            Box::pin(async move {
                let _ = reply.send(work(engine).await);
            })
        });
        self.inner.jobs.send(job).await.map_err(|_| OmemoError::Closed)?;
        result.await.map_err(|_| OmemoError::Closed)?
    }

    /// Returns once every job queued before it is done, so nothing writes to the store after.
    pub async fn flush(&self) {
        let _ = self.call(|_| Box::pin(async { Ok(()) })).await;
    }

    /// Our account.
    pub fn own_jid(&self) -> &BareJid {
        &self.inner.jid
    }

    /// Our device id, stable for the life of the store.
    pub fn device_id(&self) -> u32 {
        self.inner.device_id
    }

    /// When this device was created, in seconds since 1970: nothing sent before then was
    /// encrypted for it. `None` for stores from before this was recorded whose first signed
    /// prekey is gone.
    pub fn created_at(&self) -> Option<i64> {
        self.inner.created_at
    }

    /// The configuration in use.
    pub fn config(&self) -> &OmemoConfig {
        &self.inner.config
    }

    /// Our identity fingerprint, to show the user and other devices.
    pub async fn own_fingerprint(&self) -> Result<Fingerprint> {
        self.call(|engine| Box::pin(async move { Ok(engine.own_fingerprint()) })).await
    }

    /// Our OMEMO 0.3 bundle, to publish on [`bundle_node`] of [`Omemo::device_id`].
    pub async fn own_bundle(&self) -> Result<Bundle> {
        self.call(|engine| Box::pin(async move { engine.own_bundle() })).await
    }

    /// Our OMEMO 2 bundle, to publish as item [`Omemo::device_id`] of [`v2::BUNDLES_NODE`].
    pub async fn own_bundle_v2(&self) -> Result<v2::Bundle> {
        self.call(|engine| Box::pin(async move { engine.own_bundle_v2() })).await
    }

    /// The device list to publish, given the one currently published (`None` if
    /// there is none). Adds our device if it is missing and keeps every other
    /// device; returns `None` when the published list is already right.
    pub fn own_device_list_update(&self, current: Option<&DeviceList>) -> Option<DeviceList> {
        let own = self.inner.device_id;
        let mut devices = current.map(|list| list.devices.clone()).unwrap_or_default();
        if devices.iter().any(|device| device.id == own) {
            return None;
        }
        devices.push(Device { id: own });
        Some(DeviceList { devices })
    }

    /// Like [`Omemo::own_device_list_update`], for the OMEMO 2 device list. Our device has
    /// the same id in both lists.
    pub fn own_device_list_update_v2(&self, current: Option<&v2::DeviceList>) -> Option<v2::DeviceList> {
        let own = self.inner.device_id;
        let mut devices = current.map(|list| list.devices.clone()).unwrap_or_default();
        if devices.contains(&own) {
            return None;
        }
        devices.push(own);
        Some(v2::DeviceList { devices })
    }

    /// Encrypts `plaintext` with OMEMO 0.3 for `recipients` (each account with the device
    /// ids from its device list) and for our own other devices.
    ///
    /// Sessions are built from bundles fetched through `fetcher` where needed.
    /// Distrusted and undecided devices are left out and reported in
    /// [`EncryptOutcome::skipped`]; if that leaves a recipient with no device at all,
    /// nothing is encrypted and [`OmemoError::NoUsableDevices`] says why.
    pub async fn encrypt(
        &self,
        recipients: &[(BareJid, Vec<u32>)],
        own_other_devices: &[u32],
        plaintext: &[u8],
        fetcher: &dyn BundleFetcher,
    ) -> Result<EncryptOutcome> {
        let recipients = self.legacy(recipients, own_other_devices, Version::V03);
        let outcome = self.encrypt_message(&recipients, plaintext, plaintext, fetcher).await?;
        Ok(single(outcome, |outcome| outcome.v03))
    }

    /// Builds a key-transport element (no payload) for the same recipients, used to
    /// complete or repair sessions without a visible message.
    pub async fn encrypt_key_transport(
        &self,
        recipients: &[(BareJid, Vec<u32>)],
        own_other_devices: &[u32],
        fetcher: &dyn BundleFetcher,
    ) -> Result<EncryptOutcome> {
        let recipients = self.legacy(recipients, own_other_devices, Version::V03);
        Ok(single(self.encrypt_empty(&recipients, fetcher).await?, |outcome| outcome.v03))
    }

    /// Encrypts an SCE envelope ([`sce::Envelope::seal`]) with OMEMO 2, like
    /// [`Omemo::encrypt`].
    pub async fn encrypt_v2(
        &self,
        recipients: &[(BareJid, Vec<u32>)],
        own_other_devices: &[u32],
        envelope: &[u8],
        fetcher: &dyn BundleFetcher,
    ) -> Result<EncryptOutcome<v2::Encrypted>> {
        let recipients = self.legacy(recipients, own_other_devices, Version::V2);
        let outcome = self.encrypt_message(&recipients, envelope, envelope, fetcher).await?;
        Ok(single(outcome, |outcome| outcome.v2))
    }

    fn legacy(&self, recipients: &[(BareJid, Vec<u32>)], own_other_devices: &[u32], version: Version) -> Recipients {
        let mut accounts = recipients.to_vec();
        if !own_other_devices.is_empty() {
            accounts.push((self.inner.jid.clone(), own_other_devices.to_vec()));
        }
        match version {
            Version::V03 => Recipients { v03: accounts, v2: Vec::new() },
            Version::V2 => Recipients { v03: Vec::new(), v2: accounts },
        }
    }

    /// Encrypts a message for every device in `recipients`, each in the version given for
    /// it: `v03` (the body) for OMEMO 0.3 devices, `v2` (an SCE envelope) for OMEMO 2 ones.
    ///
    /// Sessions are built from bundles fetched through `fetcher` where needed. Distrusted
    /// and undecided devices are left out and reported in [`Outcome::skipped`]; if that
    /// leaves a recipient other than ourselves with no device at all, nothing is encrypted
    /// and [`OmemoError::NoUsableDevices`] says why.
    pub async fn encrypt_message(
        &self,
        recipients: &Recipients,
        v03: &[u8],
        v2: &[u8],
        fetcher: &dyn BundleFetcher,
    ) -> Result<Outcome> {
        let plaintexts = (Zeroizing::new(v03.to_vec()), Zeroizing::new(v2.to_vec()));
        self.encrypt_inner(recipients, Some(plaintexts), fetcher).await
    }

    /// An element without payload for the same recipients: an OMEMO 0.3 key transport, an
    /// empty OMEMO 2 message. They complete, repair or move on sessions without anything
    /// to show.
    pub async fn encrypt_empty(&self, recipients: &Recipients, fetcher: &dyn BundleFetcher) -> Result<Outcome> {
        self.encrypt_inner(recipients, None, fetcher).await
    }

    async fn encrypt_inner(
        &self,
        recipients: &Recipients,
        plaintexts: Option<engine::Plaintexts>,
        fetcher: &dyn BundleFetcher,
    ) -> Result<Outcome> {
        let recipients = recipients.clone();
        let plan = self.call(move |engine| Box::pin(async move { engine.plan(recipients) })).await?;
        let fetched = join_all(plan.need_bundle.iter().map(|(device, version)| async move {
            let bundle = match version {
                Version::V03 => {
                    fetcher.fetch_bundle(&device.jid, device.device_id).await.map(|b| b.map(AnyBundle::V03))
                }
                Version::V2 => {
                    fetcher.fetch_bundle_v2(&device.jid, device.device_id).await.map(|b| b.map(AnyBundle::V2))
                }
            };
            (device.clone(), *version, bundle.map_err(|error| error.to_string()))
        }))
        .await;
        self.call(move |engine| Box::pin(engine.encrypt(plan, fetched, plaintexts))).await
    }

    /// Decrypts an OMEMO 0.3 `<encrypted>` element from `sender`.
    ///
    /// Each message decrypts once: a second delivery gives [`OmemoError::Duplicate`].
    /// Decryption is all or nothing; a message that fails changes no state.
    pub async fn decrypt(&self, sender: &BareJid, encrypted: &Encrypted) -> Result<Decrypted> {
        let sender = sender.clone();
        let encrypted = encrypted.clone();
        self.call(move |engine| Box::pin(engine.decrypt(sender, encrypted))).await
    }

    /// Decrypts an OMEMO 2 `<encrypted>` element from `sender`, like [`Omemo::decrypt`].
    /// The plaintext is an SCE envelope: parse it with [`sce::Envelope::parse`] and check
    /// its affixes.
    pub async fn decrypt_v2(&self, sender: &BareJid, encrypted: &v2::Encrypted) -> Result<Decrypted> {
        let sender = sender.clone();
        let encrypted = encrypted.clone();
        self.call(move |engine| Box::pin(engine.decrypt_v2(sender, encrypted))).await
    }

    /// Replaces the session with a device with a fresh one and returns the element without
    /// payload to send to that device, so it starts over too. For OMEMO 0.3 this repairs a
    /// [`OmemoError::BrokenSession`]; for OMEMO 2 it is also what the user's "reset session"
    /// does.
    ///
    /// Returns `Ok(None)` if the device was already rebuilt within
    /// [`OmemoConfig::rebuild_cooldown`].
    pub async fn rebuild(
        &self,
        jid: &BareJid,
        device_id: u32,
        version: Version,
        fetcher: &dyn BundleFetcher,
    ) -> Result<Option<Outcome>> {
        let device = DeviceAddress { jid: jid.clone(), device_id };
        let go_ahead =
            self.call(move |engine| Box::pin(async move { engine.prepare_rebuild(&device, version) })).await?;
        if !go_ahead {
            return Ok(None);
        }
        let accounts = vec![(jid.clone(), vec![device_id])];
        let recipients = match version {
            Version::V03 => Recipients { v03: accounts, v2: Vec::new() },
            Version::V2 => Recipients { v03: Vec::new(), v2: accounts },
        };
        Ok(Some(self.encrypt_empty(&recipients, fetcher).await?))
    }

    /// [`Omemo::rebuild`] for an OMEMO 0.3 session.
    pub async fn rebuild_session(
        &self,
        jid: &BareJid,
        device_id: u32,
        fetcher: &dyn BundleFetcher,
    ) -> Result<Option<EncryptOutcome>> {
        let rebuilt = self.rebuild(jid, device_id, Version::V03, fetcher).await?;
        Ok(rebuilt.map(|outcome| single(outcome, |outcome| outcome.v03)))
    }

    /// Remembers that these devices of `jid` are in its OMEMO 2 device list (call it with every
    /// list read). From then on they never get OMEMO 0.3 ([`SkipReason::SpeaksOmemo2`]), even
    /// if they leave the list: only the server would see a difference. A device that sent
    /// OMEMO 2 is remembered by the engine itself, and its OMEMO 0.3 messages are refused
    /// ([`OmemoError::Downgrade`]).
    pub async fn note_omemo2_devices(&self, jid: &BareJid, device_ids: &[u32]) -> Result<()> {
        let (jid, device_ids) = (jid.clone(), device_ids.to_vec());
        self.call(move |engine| Box::pin(async move { engine.note_omemo2_devices(&jid, &device_ids) })).await
    }

    /// The devices of `jid` known to speak OMEMO 2 (see [`Omemo::note_omemo2_devices`]).
    pub async fn omemo2_devices(&self, jid: &BareJid) -> Result<Vec<u32>> {
        let jid = jid.clone();
        self.call(move |engine| Box::pin(async move { engine.store.omemo2_devices(jid.as_str()) })).await
    }

    /// The devices known for an account (ours: our other devices), with their
    /// fingerprints and trust.
    pub async fn devices(&self, jid: &BareJid) -> Result<Vec<DeviceInfo>> {
        let jid = jid.clone();
        self.call(move |engine| Box::pin(async move { engine.devices(&jid) })).await
    }

    /// Marks a device verified after the user compared `fingerprint` with it. From
    /// then on, new devices of that account need the user's decision.
    pub async fn verify_device(&self, jid: &BareJid, device_id: u32, fingerprint: &Fingerprint) -> Result<()> {
        self.set_trust(jid, device_id, Trust::Verified, Some(*fingerprint)).await
    }

    /// Accepts a device without verifying it (for undecided devices).
    pub async fn trust_device(&self, jid: &BareJid, device_id: u32) -> Result<()> {
        self.set_trust(jid, device_id, Trust::BlindlyTrusted, None).await
    }

    /// Rejects a device: nothing is encrypted for it any more.
    pub async fn distrust_device(&self, jid: &BareJid, device_id: u32) -> Result<()> {
        self.set_trust(jid, device_id, Trust::Distrusted, None).await
    }

    async fn set_trust(
        &self,
        jid: &BareJid,
        device_id: u32,
        trust: Trust,
        expected: Option<Fingerprint>,
    ) -> Result<()> {
        let device = DeviceAddress { jid: jid.clone(), device_id };
        self.call(move |engine| Box::pin(async move { engine.set_trust(&device, trust, expected.as_ref()) })).await
    }

    /// Housekeeping: rotates the signed prekeys when due, deletes expired keys and
    /// refills one-time prekeys. Call it about daily, and publish the bundles of the
    /// versions it returns again.
    pub async fn maintain(&self) -> Result<Vec<Version>> {
        self.call(|engine| Box::pin(async move { engine.maintain() })).await
    }

    /// Replaces both versions' signed prekeys now (the old ones stay valid for
    /// [`OmemoConfig::signed_prekey_grace`]). Publish both bundles afterwards.
    pub async fn rotate_signed_prekey(&self) -> Result<()> {
        self.call(|engine| Box::pin(async move { engine.rotate_signed_prekey() })).await
    }

    /// Stops the engine and closes the store once queued work is done. Other clones
    /// of this handle get [`OmemoError::Closed`] afterwards.
    pub async fn close(self) -> Result<()> {
        let (closed, done) = oneshot::channel::<()>();
        let job: Job = Box::new(move |engine| {
            Box::pin(async move {
                engine.shut_down(closed);
            })
        });
        self.inner.jobs.send(job).await.map_err(|_| OmemoError::Closed)?;
        done.await.map_err(|_| OmemoError::Closed)
    }
}

/// The one element of an outcome for a single version.
fn single<E>(outcome: Outcome, element: impl FnOnce(Outcome) -> Option<E>) -> EncryptOutcome<E> {
    let recipients = outcome.recipients.iter().map(|(device, _)| device.clone()).collect();
    let skipped = outcome.skipped.clone();
    let encrypted = element(outcome).expect("an outcome with recipients has their version's element");
    EncryptOutcome { encrypted, recipients, skipped }
}
