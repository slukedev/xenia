//! End-to-end encryption with OMEMO 0.3 (XEP-0384 version 0.3, `eu.siacs.conversations.axolotl`),
//! the version Conversations, Monal, Dino and Gajim speak, on [`xenia_omemo`].
//!
//! - **Publishing.** After every new session our device joins our device list (merged with the
//!   other devices there) and our bundle is published, both with `access_model=open`. The bundle
//!   is published again when a one-time prekey gets used and after the daily housekeeping.
//! - **Following.** We advertise `eu.siacs.conversations.axolotl.devicelist+notify`, so contacts'
//!   device lists are pushed to us; they're cached in the account database and fetched on demand
//!   when missing. Bundles are fetched from PEP when a session is needed.
//! - **Policy.** A one-to-one chat is encrypted by default once the contact has published
//!   devices (and stays encrypted after the first encrypted message, unless the person turns it
//!   off); members-only rooms that show real addresses encrypt for every member's and
//!   occupant's devices; public and semi-anonymous rooms, and private messages in rooms, can't
//!   be encrypted. When a conversation is encrypted nothing is ever sent in the clear instead: a
//!   send that can't be encrypted fails with [`XmppError::Encryption`], naming why.
//! - **Trust.** Blind Trust Before Verification. After the person verifies one device of an
//!   account, new devices of that account are undecided and sending fails with
//!   [`EncryptionError::UndecidedDevices`] until the person decides.
//! - **Receiving.** Live messages, carbons and archive results are decrypted; each decrypts
//!   once, so a replay keeps the text stored the first time. Key-transport messages show
//!   nothing. A broken session is rebuilt and the sender told with a key-transport message.

mod devices;
mod messages;

use std::sync::Arc;

use jid::{BareJid, Jid};

pub(crate) use devices::{maintain, on_device_list_event, publish_own};
pub(crate) use messages::{Decoded, decrypt, eme_hint, encrypt, encrypted_payload};
pub use xenia_omemo::{DEVICE_LIST_NODE, Fingerprint};

use crate::{
    XmppAccount,
    account::Inner,
    error::{Result, XmppError},
    models::{
        ConversationJid, ConversationKind, DeviceTrust, EncryptionError, EncryptionState, OmemoDevice, XmppEvent,
    },
    store,
};

/// The feature that subscribes us to device lists (XEP-0163 `+notify`).
pub(crate) const DEVICE_LIST_NOTIFY: &str = "eu.siacs.conversations.axolotl.devicelist+notify";

pub(crate) fn engine_error(error: xenia_omemo::OmemoError) -> XmppError {
    XmppError::Encryption(EncryptionError::Engine { message: error.to_string() })
}

/// Who a conversation's messages are encrypted for, or `None` when they go in the clear.
pub(crate) async fn recipients(inner: &Arc<Inner>, to: &Jid, kind: ConversationKind) -> Result<Option<Vec<BareJid>>> {
    match state(inner, to, kind).await? {
        EncryptionState::On => {}
        EncryptionState::Off | EncryptionState::Unavailable => return Ok(None),
    }
    let bare = to.to_bare();
    match kind {
        ConversationKind::Chat => {
            // Once a chat has been encrypted it stays so, even if the contact's devices vanish:
            // that is a failure to send, not a reason to fall back to plain text.
            let key = bare.to_string();
            inner
                .store
                .call(move |c| {
                    store::ensure_conversation(c, &key, ConversationKind::Chat)?;
                    store::set_encryption_setting(c, &key, Some(true)).map(|_| ())
                })
                .await?;
            Ok(Some(vec![bare]))
        }
        ConversationKind::Group => Ok(Some(room_recipients(inner, &bare))),
        ConversationKind::Private => Ok(None),
    }
}

/// Everyone whose devices a room message is encrypted for: members and occupants, by their
/// real addresses, without us.
fn room_recipients(inner: &Inner, room: &BareJid) -> Vec<BareJid> {
    let rt = inner.rt();
    let Some(state) = rt.rooms.get(room) else { return Vec::new() };
    let mut jids: Vec<BareJid> =
        state.members.iter().cloned().chain(state.occupants.values().filter_map(|o| o.jid.clone())).collect();
    jids.retain(|jid| jid != inner.me());
    jids.sort();
    jids.dedup();
    jids
}

/// A conversation's encryption, from the person's choice and what the other side supports.
pub(crate) async fn state(inner: &Arc<Inner>, jid: &Jid, kind: ConversationKind) -> Result<EncryptionState> {
    let key = jid.to_string();
    match kind {
        ConversationKind::Private => Ok(EncryptionState::Unavailable),
        ConversationKind::Group => {
            let room = jid.to_bare();
            let live = inner.rt().rooms.get(&room).map(|r| r.private);
            let lookup = key.clone();
            let private = match live {
                Some(private) => private,
                None => inner.store.call(move |c| store::room_private(c, &lookup)).await?.unwrap_or(false),
            };
            if !private {
                return Ok(EncryptionState::Unavailable);
            }
            let setting = inner.store.call(move |c| store::encryption_setting(c, &key)).await?;
            Ok(if setting.unwrap_or(true) { EncryptionState::On } else { EncryptionState::Off })
        }
        ConversationKind::Chat => {
            let setting = inner.store.call(move |c| store::encryption_setting(c, &key)).await?;
            match setting {
                Some(true) => Ok(EncryptionState::On),
                Some(false) => Ok(EncryptionState::Off),
                None => {
                    let bare = jid.to_bare();
                    let devices = devices::device_list(inner, &bare, false).await.map_err(|error| match error {
                        XmppError::NotConnected | XmppError::Timeout => {
                            XmppError::Encryption(EncryptionError::DeviceListUnavailable { jid: bare.clone() })
                        }
                        other => other,
                    })?;
                    Ok(if devices.is_empty() { EncryptionState::Off } else { EncryptionState::On })
                }
            }
        }
    }
}

impl XmppAccount {
    async fn conversation_kind(&self, jid: &Jid) -> Result<ConversationKind> {
        Ok(self.resolve_conversation(jid).await?.1)
    }

    /// Whether a conversation is end-to-end encrypted. For a one-to-one chat nobody set, this
    /// reads the contact's device list (from the cache, else the server).
    pub async fn encryption_state(&self, conversation: &(impl ConversationJid + ?Sized)) -> Result<EncryptionState> {
        let (jid, kind) = self.resolve_conversation(&conversation.conversation_jid()).await?;
        state(&self.inner, &jid, kind).await
    }

    /// Turns encryption on or off for a conversation; the choice is kept. Turning it on where it
    /// can't work fails with [`EncryptionError::NotPossible`].
    pub async fn set_encryption(&self, conversation: &(impl ConversationJid + ?Sized), on: bool) -> Result<()> {
        let jid = conversation.conversation_jid();
        let kind = self.conversation_kind(&jid).await?;
        if on && state(&self.inner, &jid, kind).await? == EncryptionState::Unavailable {
            return Err(XmppError::Encryption(EncryptionError::NotPossible));
        }
        let key = jid.to_string();
        self.inner
            .store
            .call(move |c| {
                store::ensure_conversation(c, &key, kind)?;
                store::set_encryption_setting(c, &key, Some(on))
            })
            .await?;
        self.inner.emit(XmppEvent::ConversationsChanged);
        Ok(())
    }

    /// This device's OMEMO device id.
    pub fn own_device_id(&self) -> u32 {
        self.inner.omemo.device_id()
    }

    /// This device's fingerprint, to show next to a QR code or read out.
    pub async fn own_fingerprint(&self) -> Result<Fingerprint> {
        self.inner.omemo.own_fingerprint().await.map_err(engine_error)
    }

    /// An account's OMEMO devices (for our own account: our other devices) with fingerprints and
    /// trust: the published ones, and ones we've talked to before. Reads the device list and the
    /// bundles of devices we haven't talked to yet from the server when connected.
    pub async fn omemo_devices(&self, jid: &BareJid) -> Result<Vec<OmemoDevice>> {
        let inner = &self.inner;
        let published = match devices::device_list(inner, jid, true).await {
            Ok(list) => list,
            Err(_) => {
                let key = jid.to_string();
                inner.store.call(move |c| store::device_list(c, &key)).await?.unwrap_or_default()
            }
        };
        let known = inner.omemo.devices(jid).await.map_err(engine_error)?;
        let own = (jid == inner.me()).then(|| inner.omemo.device_id());
        let mut out: Vec<OmemoDevice> = known
            .iter()
            .map(|device| OmemoDevice {
                device_id: device.device_id,
                fingerprint: Some(device.fingerprint),
                trust: Some(DeviceTrust::from(device.trust)),
                active: published.contains(&device.device_id),
                has_session: device.has_session,
            })
            .collect();
        for &device_id in &published {
            if Some(device_id) == own || out.iter().any(|d| d.device_id == device_id) {
                continue;
            }
            let fingerprint = if inner.link.state().is_connected() {
                devices::bundle_fingerprint(inner, jid, device_id).await
            } else {
                None
            };
            out.push(OmemoDevice { device_id, fingerprint, trust: None, active: true, has_session: false });
        }
        out.sort_by_key(|d| (!d.active, d.device_id));
        Ok(out)
    }

    /// How far I trust each device of an account I've exchanged keys with, by device id. Reads
    /// only this device's trust store, so it's cheap enough to call whenever trust changes
    /// ([`XmppEvent::DevicesChanged`]); devices never used aren't in it.
    pub async fn known_device_trust(&self, jid: &BareJid) -> Result<std::collections::HashMap<u32, DeviceTrust>> {
        let known = self.inner.omemo.devices(jid).await.map_err(engine_error)?;
        Ok(known.into_iter().map(|device| (device.device_id, DeviceTrust::from(device.trust))).collect())
    }

    /// Makes sure the engine knows a device's identity (from its bundle) before a trust change.
    async fn learn_device(&self, jid: &BareJid, device_id: u32) -> Result<()> {
        let known = self.inner.omemo.devices(jid).await.map_err(engine_error)?;
        if known.iter().any(|d| d.device_id == device_id) {
            return Ok(());
        }
        // Building a session records the device's identity; the element itself isn't sent.
        let fetcher = devices::PepBundles { inner: self.inner.clone() };
        let recipients: Vec<(BareJid, Vec<u32>)> =
            if jid == self.jid() { Vec::new() } else { vec![(jid.clone(), vec![device_id])] };
        let own: Vec<u32> = if jid == self.jid() { vec![device_id] } else { Vec::new() };
        let _ = self.inner.omemo.encrypt_key_transport(&recipients, &own, &fetcher).await;
        Ok(())
    }

    /// Marks a device verified after the person compared `fingerprint` with it (in person, or a
    /// scanned QR code). From then on, new devices of that account need a decision.
    pub async fn verify_device(&self, jid: &BareJid, device_id: u32, fingerprint: &Fingerprint) -> Result<()> {
        self.learn_device(jid, device_id).await?;
        self.inner.omemo.verify_device(jid, device_id, fingerprint).await.map_err(trust_error)?;
        self.inner.emit(XmppEvent::DevicesChanged { jid: jid.clone() });
        Ok(())
    }

    /// Accepts a device without verifying it (an undecided one, or a rejected one again).
    pub async fn trust_device(&self, jid: &BareJid, device_id: u32) -> Result<()> {
        self.learn_device(jid, device_id).await?;
        self.inner.omemo.trust_device(jid, device_id).await.map_err(trust_error)?;
        self.inner.emit(XmppEvent::DevicesChanged { jid: jid.clone() });
        Ok(())
    }

    /// Rejects a device: nothing is encrypted for it any more.
    pub async fn distrust_device(&self, jid: &BareJid, device_id: u32) -> Result<()> {
        self.learn_device(jid, device_id).await?;
        self.inner.omemo.distrust_device(jid, device_id).await.map_err(trust_error)?;
        self.inner.emit(XmppEvent::DevicesChanged { jid: jid.clone() });
        Ok(())
    }
}

fn trust_error(error: xenia_omemo::OmemoError) -> XmppError {
    match error {
        xenia_omemo::OmemoError::UnknownDevice { .. } => XmppError::NotFound,
        xenia_omemo::OmemoError::FingerprintMismatch { .. } => {
            XmppError::invalid("the fingerprint doesn't match the device")
        }
        other => engine_error(other),
    }
}
