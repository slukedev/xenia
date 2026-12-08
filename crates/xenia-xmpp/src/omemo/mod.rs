//! End-to-end encryption with OMEMO on [`xenia_omemo`], in both versions: OMEMO 2 (XEP-0384
//! version 0.8 and later, `urn:xmpp:omemo:2`) and OMEMO 0.3 (`eu.siacs.conversations.axolotl`),
//! the version Conversations, Monal and Dino speak.
//!
//! - **Publishing.** After every new session our device joins both device lists (merged with
//!   the other devices there) under the same id, and both bundles are published, all with
//!   `access_model=open`; OMEMO 2's bundles node keeps one item per device (`max_items=max`).
//!   A bundle is published again when one of its one-time prekeys gets used and after the
//!   daily housekeeping.
//! - **Following.** We advertise `+notify` for both device list nodes, so contacts' lists are
//!   pushed to us; they're cached in the account database and fetched on demand when missing.
//!   Bundles are fetched from PEP when a session is needed.
//! - **Versions.** Chosen per device: every device in an OMEMO 2 list gets OMEMO 2, devices only
//!   in an OMEMO 0.3 list get 0.3, in the same `<message>`. A device once listed for OMEMO 2,
//!   or heard speaking it, never gets 0.3 again, and once heard its 0.3 messages are refused: a
//!   server that edits device lists can't take OMEMO 2 away. OMEMO 2 encrypts an SCE envelope
//!   (XEP-0420) whose `from` and `to` affixes are checked on receipt.
//! - **Protected elements.** What changes what a message says (corrections, replies and their
//!   fallbacks, retractions, reactions) goes inside the OMEMO 2 envelope, and also beside the
//!   encryption only when a device reads it through OMEMO 0.3 or not at all. For a message
//!   decrypted through OMEMO 2 those elements count only from the envelope; copies beside it
//!   are ignored. A correction in the clear never replaces an encrypted message's text.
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
//!   once, so a replay keeps the text stored the first time, and a copy of a message stored
//!   readable isn't decrypted again. A message that failed for a reason that can pass (its
//!   session not there yet, a room member not known yet) keeps its stanza and is tried again
//!   after each catch-up and each new session, a few times; a message not encrypted for this
//!   device never is. Key-transport messages show nothing. A new session and the first message of a long one-sided chain are answered with
//!   an empty message, so the sender's ratchet moves on. A broken OMEMO 0.3 session, or a
//!   missing OMEMO 2 one, is rebuilt and the sender told with a key-transport message. OMEMO 2
//!   forbids rebuilding on other decryption errors; [`XmppAccount::reset_omemo_session`] does
//!   it when the person asks.

mod devices;
mod messages;

use std::sync::Arc;

use jid::{BareJid, Jid};

pub(crate) use devices::{list_version, maintain, on_device_list_event, publish_own};
pub(crate) use messages::{
    Addressing, Decoded, Reach, decrypt, eme_hint, encrypt, introduce, is_encrypted, listed_by_its_account,
};
pub use xenia_omemo::{DEVICE_LIST_NODE, Fingerprint, Version as OmemoVersion};

use crate::{
    XmppAccount,
    account::Inner,
    error::{Result, XmppError},
    models::{
        ConversationJid, ConversationKind, DeviceTrust, EncryptionError, EncryptionState, OmemoDevice, XmppEvent,
    },
    store,
};

/// The feature that subscribes us to OMEMO 0.3 device lists (XEP-0163 `+notify`).
pub(crate) const DEVICE_LIST_NOTIFY: &str = "eu.siacs.conversations.axolotl.devicelist+notify";
/// The same for OMEMO 2 device lists.
pub(crate) const DEVICE_LIST_NOTIFY_V2: &str = "urn:xmpp:omemo:2:devices+notify";

pub(crate) fn engine_error(error: xenia_omemo::OmemoError) -> XmppError {
    XmppError::Encryption(EncryptionError::Engine { message: error.to_string() })
}

/// Who a conversation's messages are encrypted for, or `None` when they go in the clear.
pub(crate) async fn recipients(inner: &Arc<Inner>, to: &Jid, kind: ConversationKind) -> Result<Option<Vec<BareJid>>> {
    match state(inner, to, kind).await? {
        EncryptionState::On { .. } => {}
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
            if !setting.unwrap_or(true) {
                return Ok(EncryptionState::Off);
            }
            Ok(EncryptionState::On { version: cached_version(inner, &room_recipients(inner, &room)).await? })
        }
        ConversationKind::Chat => {
            let setting = inner.store.call(move |c| store::encryption_setting(c, &key)).await?;
            match setting {
                Some(true) => Ok(EncryptionState::On { version: cached_version(inner, &[jid.to_bare()]).await? }),
                Some(false) => Ok(EncryptionState::Off),
                None => {
                    let bare = jid.to_bare();
                    let devices = devices::device_list(inner, &bare, false).await.map_err(|error| match error {
                        XmppError::NotConnected | XmppError::Timeout => {
                            XmppError::Encryption(EncryptionError::DeviceListUnavailable { jid: bare.clone() })
                        }
                        other => other,
                    })?;
                    if devices.is_empty() {
                        return Ok(EncryptionState::Off);
                    }
                    Ok(EncryptionState::On { version: cached_version(inner, &[bare]).await? })
                }
            }
        }
    }
}

/// The version a conversation's messages go out in, from the device lists as last seen: OMEMO
/// 2 when every device gets it, OMEMO 0.3 when any falls back to it. Devices known to speak
/// OMEMO 2 that are only in an OMEMO 0.3 list now get nothing, so they don't count. Accounts
/// whose lists were never read count as OMEMO 0.3.
async fn cached_version(inner: &Arc<Inner>, accounts: &[BareJid]) -> Result<OmemoVersion> {
    let own = inner.omemo.device_id();
    let mut lists = Vec::with_capacity(accounts.len() + 1);
    for jid in accounts.iter().chain(std::iter::once(inner.me())) {
        match devices::cached_device_list(inner, jid).await? {
            Some(mut devices) => {
                let speak_v2 = inner.omemo.omemo2_devices(jid).await.map_err(engine_error)?;
                devices.v03.retain(|id| devices.v2.contains(id) || !speak_v2.contains(id));
                lists.push((jid.clone(), devices.without(own)));
            }
            None if jid == inner.me() => {}
            None => return Ok(OmemoVersion::V03),
        }
    }
    Ok(messages::conversation_version(&lists))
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
            Err(_) => devices::cached_device_list(inner, jid).await?.unwrap_or_default(),
        };
        let known = inner.omemo.devices(jid).await.map_err(engine_error)?;
        let own = (jid == inner.me()).then(|| inner.omemo.device_id());
        let mut out: Vec<OmemoDevice> = known
            .iter()
            .map(|device| OmemoDevice {
                device_id: device.device_id,
                fingerprint: Some(device.fingerprint),
                trust: Some(DeviceTrust::from(device.trust)),
                active: published.contains(device.device_id),
                has_session: device.has_session,
                versions: published.versions_of(device.device_id),
            })
            .collect();
        for device_id in published.all() {
            if Some(device_id) == own || out.iter().any(|d| d.device_id == device_id) {
                continue;
            }
            let version = if published.v2.contains(&device_id) { OmemoVersion::V2 } else { OmemoVersion::V03 };
            let fingerprint = if inner.link.state().is_connected() {
                devices::bundle_fingerprint(inner, jid, device_id, version).await
            } else {
                None
            };
            let versions = published.versions_of(device_id);
            out.push(OmemoDevice { device_id, fingerprint, trust: None, active: true, has_session: false, versions });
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
        let published = devices::device_list(&self.inner, jid, false).await.unwrap_or_default();
        let accounts = vec![(jid.clone(), vec![device_id])];
        let recipients = if published.v2.contains(&device_id) {
            xenia_omemo::Recipients { v03: Vec::new(), v2: accounts }
        } else {
            xenia_omemo::Recipients { v03: accounts, v2: Vec::new() }
        };
        let _ = self.inner.omemo.encrypt_empty(&recipients, &fetcher).await;
        Ok(())
    }

    /// Replaces the sessions with a device by fresh ones and tells the device, for when its
    /// messages stopped decrypting. OMEMO 2 leaves this to the person rather than doing it on
    /// any decryption error.
    pub async fn reset_omemo_session(&self, jid: &BareJid, device_id: u32) -> Result<()> {
        let known = self.inner.omemo.devices(jid).await.map_err(engine_error)?;
        let device = known.iter().find(|d| d.device_id == device_id).ok_or(XmppError::NotFound)?;
        for &version in &device.session_versions {
            messages::repair(&self.inner, jid, device_id, version).await;
        }
        self.inner.emit(XmppEvent::DevicesChanged { jid: jid.clone() });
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
