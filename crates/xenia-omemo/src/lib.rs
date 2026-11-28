//! OMEMO 0.3 end-to-end encryption (XEP-0384 version 0.3, namespace
//! `eu.siacs.conversations.axolotl`), the version Conversations, Monal, Dino and Gajim
//! speak.
//!
//! The crate knows nothing about the XMPP connection. The XMPP layer
//!
//! * publishes [`Omemo::own_bundle`] and the device list from
//!   [`Omemo::own_device_list_update`] after login, and again whenever
//!   [`Decrypted::republish_bundle`] or [`Omemo::maintain`] says so;
//! * passes contacts' device lists to [`Omemo::encrypt`] and fetches bundles for it
//!   through a [`BundleFetcher`];
//! * hands received `<encrypted>` elements to [`Omemo::decrypt`], and on
//!   [`OmemoError::BrokenSession`] sends what [`Omemo::rebuild_session`] returns.
//!
//! The Signal protocol itself is libsignal's (`third_party/libsignal`). All crypto
//! runs on one dedicated thread that owns the account's SQLite store; [`Omemo`] is a
//! cheap, cloneable, `Send + Sync` handle to it.

mod bundle;
mod config;
mod decrypt;
mod encrypt;
mod engine;
mod error;
mod payload;
mod signal_store;
mod store;
mod trust;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::future::join_all;
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

pub use config::OmemoConfig;
pub use decrypt::{Decrypted, parse_encrypted};
pub use encrypt::{BundleFetcher, DeviceAddress, EncryptOutcome, FetchError, SkipReason, SkippedDevice};
pub use engine::DeviceInfo;
pub use error::{OmemoError, Result};
pub use store::StoreLocation;
pub use trust::{Fingerprint, Trust};
pub use xmpp_parsers::jid::BareJid;
pub use xmpp_parsers::legacy_omemo::{Bundle, Device, DeviceList, Encrypted};

use engine::Engine;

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
                    if opened.send(Ok(engine.device_id())).is_err() {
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
        let device_id = opening.await.map_err(|_| OmemoError::Closed)??;
        Ok(Self { inner: Arc::new(Inner { jobs, jid: own_jid, device_id, config }) })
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

    /// Our account.
    pub fn own_jid(&self) -> &BareJid {
        &self.inner.jid
    }

    /// Our device id, stable for the life of the store.
    pub fn device_id(&self) -> u32 {
        self.inner.device_id
    }

    /// The configuration in use.
    pub fn config(&self) -> &OmemoConfig {
        &self.inner.config
    }

    /// Our identity fingerprint, to show the user and other devices.
    pub async fn own_fingerprint(&self) -> Result<Fingerprint> {
        self.call(|engine| Box::pin(async move { Ok(engine.own_fingerprint()) })).await
    }

    /// Our bundle, to publish on [`bundle_node`] of [`Omemo::device_id`].
    pub async fn own_bundle(&self) -> Result<Bundle> {
        self.call(|engine| Box::pin(async move { engine.own_bundle() })).await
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

    /// Encrypts `plaintext` for `recipients` (each account with the device ids from
    /// its device list) and for our own other devices.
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
        let plaintext = Zeroizing::new(plaintext.to_vec());
        self.encrypt_inner(recipients, own_other_devices, Some(plaintext), fetcher).await
    }

    /// Builds a key-transport element (no payload) for the same recipients, used to
    /// complete or repair sessions without a visible message.
    pub async fn encrypt_key_transport(
        &self,
        recipients: &[(BareJid, Vec<u32>)],
        own_other_devices: &[u32],
        fetcher: &dyn BundleFetcher,
    ) -> Result<EncryptOutcome> {
        self.encrypt_inner(recipients, own_other_devices, None, fetcher).await
    }

    async fn encrypt_inner(
        &self,
        recipients: &[(BareJid, Vec<u32>)],
        own_other_devices: &[u32],
        plaintext: Option<Zeroizing<Vec<u8>>>,
        fetcher: &dyn BundleFetcher,
    ) -> Result<EncryptOutcome> {
        let recipients = recipients.to_vec();
        let own_devices = own_other_devices.to_vec();
        let plan = self.call(move |engine| Box::pin(async move { engine.plan(recipients, own_devices) })).await?;
        let fetched = join_all(plan.need_bundle.iter().map(|device| async move {
            let bundle = fetcher.fetch_bundle(&device.jid, device.device_id).await.map_err(|error| error.to_string());
            (device.clone(), bundle)
        }))
        .await;
        self.call(move |engine| Box::pin(engine.encrypt(plan, fetched, plaintext))).await
    }

    /// Decrypts an `<encrypted>` element from `sender`.
    ///
    /// Each message decrypts once: a second delivery gives [`OmemoError::Duplicate`].
    /// Decryption is all or nothing; a message that fails changes no state.
    pub async fn decrypt(&self, sender: &BareJid, encrypted: &Encrypted) -> Result<Decrypted> {
        let sender = sender.clone();
        let encrypted = encrypted.clone();
        self.call(move |engine| Box::pin(engine.decrypt(sender, encrypted))).await
    }

    /// Replaces a broken session with a fresh one and returns the key-transport
    /// element to send to that device, so it starts over too.
    ///
    /// Returns `Ok(None)` if the device was already rebuilt within
    /// [`OmemoConfig::rebuild_cooldown`].
    pub async fn rebuild_session(
        &self,
        jid: &BareJid,
        device_id: u32,
        fetcher: &dyn BundleFetcher,
    ) -> Result<Option<EncryptOutcome>> {
        let device = DeviceAddress { jid: jid.clone(), device_id };
        let go_ahead = self.call(move |engine| Box::pin(async move { engine.prepare_rebuild(&device) })).await?;
        if !go_ahead {
            return Ok(None);
        }
        let outcome = if *jid == self.inner.jid {
            self.encrypt_key_transport(&[], &[device_id], fetcher).await?
        } else {
            self.encrypt_key_transport(&[(jid.clone(), vec![device_id])], &[], fetcher).await?
        };
        Ok(Some(outcome))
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

    /// Housekeeping: rotates the signed prekey when due, deletes expired keys and
    /// refills one-time prekeys. Call it about daily; when it returns `true`, publish
    /// [`Omemo::own_bundle`] again.
    pub async fn maintain(&self) -> Result<bool> {
        self.call(|engine| Box::pin(async move { engine.maintain() })).await
    }

    /// Replaces the signed prekey now (the old one stays valid for
    /// [`OmemoConfig::signed_prekey_grace`]). Publish [`Omemo::own_bundle`] afterwards.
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
