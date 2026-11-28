//! Encrypting what we send and decrypting what arrives, and repairing broken sessions with
//! key-transport messages.

use std::sync::Arc;

use jid::{BareJid, Jid};
use minidom::Element;
use xenia_omemo::{EncryptOutcome, OmemoError, SkipReason, parse_encrypted};
use xmpp_parsers::message::{Message, MessageType};

use super::devices::{PepBundles, device_list, own_other_devices};
use crate::{
    account::Inner,
    error::{Result, XmppError},
    models::{DeviceTrust, EncryptionError, MessageEncryption, UndecidedDevice},
    payloads::StoreHint,
};

/// The namespace of OMEMO 0.3 payloads.
pub(crate) const NS_OMEMO: &str = "eu.siacs.conversations.axolotl";

/// What an incoming `<encrypted/>` element held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decoded {
    /// The text, and who sent it.
    Text { text: String, encryption: MessageEncryption },
    /// A key-transport element: it moved a session along and has nothing to show.
    KeyTransport,
    /// Already decrypted once (an archive replay of a live message, or the other way round).
    /// The copy we stored the first time is the one to keep.
    Duplicate,
    /// Our own message, sent from this device: we don't encrypt for ourselves, the stored copy
    /// has the text.
    FromThisDevice,
    /// Couldn't be read here; shown as such.
    Failed,
}

fn failed() -> Decoded {
    Decoded::Failed
}

/// The `<encrypted/>` element of a message, if it has one.
pub(crate) fn encrypted_payload(message: &Message) -> Option<&Element> {
    message.payloads.iter().find(|p| p.is("encrypted", NS_OMEMO))
}

/// Decrypts an incoming `<encrypted/>` element from `sender` (their bare address; ours for
/// copies of what our other devices sent). `live` messages may trigger a session repair.
pub(crate) async fn decrypt(inner: &Arc<Inner>, sender: &BareJid, element: &Element) -> Decoded {
    let omemo = &inner.omemo;
    let Ok(encrypted) = parse_encrypted(element.clone(), omemo.config()) else {
        tracing::info!("dropping a malformed OMEMO element");
        return failed();
    };
    if sender == inner.me() && encrypted.header.sid == omemo.device_id() {
        return Decoded::FromThisDevice;
    }
    match omemo.decrypt(sender, &encrypted).await {
        Ok(decrypted) => {
            if decrypted.new_session {
                // A device started (or restarted) a session with us: its state changed.
                inner.emit(crate::models::XmppEvent::DevicesChanged { jid: sender.clone() });
            }
            if decrypted.republish_bundle {
                let inner = inner.clone();
                tokio::spawn(async move {
                    if let Err(error) = super::devices::publish_bundle(&inner).await {
                        tracing::info!(%error, "couldn't republish our OMEMO bundle");
                    }
                });
            }
            let Some(plaintext) = decrypted.plaintext else { return Decoded::KeyTransport };
            match String::from_utf8(plaintext) {
                Ok(text) => Decoded::Text {
                    text,
                    encryption: MessageEncryption {
                        sender_device: Some(decrypted.sender_device),
                        sender_trust: Some(DeviceTrust::from(decrypted.trust)),
                        failed: false,
                    },
                },
                Err(_) => failed(),
            }
        }
        Err(OmemoError::Duplicate) => Decoded::Duplicate,
        Err(OmemoError::BrokenSession { jid, device_id }) => {
            tracing::info!(device_id, "OMEMO session broken; rebuilding it");
            let inner = inner.clone();
            tokio::spawn(async move { repair(&inner, &jid, device_id).await });
            failed()
        }
        Err(error) => {
            tracing::info!(%error, "couldn't decrypt an OMEMO message");
            failed()
        }
    }
}

/// Replaces a broken session and sends the device a key-transport message, so it starts over too.
async fn repair(inner: &Arc<Inner>, jid: &BareJid, device_id: u32) {
    let fetcher = PepBundles { inner: inner.clone() };
    match inner.omemo.rebuild_session(jid, device_id, &fetcher).await {
        Ok(Some(outcome)) => send_key_transport(inner, jid, outcome).await,
        Ok(None) => {}
        Err(error) => tracing::info!(%error, "couldn't rebuild an OMEMO session"),
    }
}

async fn send_key_transport(inner: &Inner, to: &BareJid, outcome: EncryptOutcome) {
    let mut message = Message::new(Some(Jid::from(to.clone())));
    message.type_ = MessageType::Chat;
    message.id = Some(xmpp_parsers::message::Id(crate::util::new_id()));
    message.payloads.push(outcome.encrypted.into());
    message.payloads.push(StoreHint.into());
    if let Err(error) = inner.link.send(message).await {
        tracing::info!(%error, "couldn't send an OMEMO key transport");
    }
}

/// Encrypts `text` for every device of `recipients` and our own other devices. Fails rather
/// than leave anyone out silently: no devices, only unusable ones, or new devices waiting for
/// the person's decision.
pub(crate) async fn encrypt(inner: &Arc<Inner>, recipients: &[BareJid], text: &str) -> Result<Element> {
    let mut targets = Vec::with_capacity(recipients.len());
    for jid in recipients {
        let mut devices = device_list(inner, jid, false).await.map_err(|error| unavailable(jid, error))?;
        if devices.is_empty() {
            // Maybe they started using OMEMO since we last looked.
            devices = device_list(inner, jid, true).await.map_err(|error| unavailable(jid, error))?;
        }
        if devices.is_empty() {
            return Err(XmppError::Encryption(EncryptionError::NoDevices { jid: jid.clone() }));
        }
        targets.push((jid.clone(), devices));
    }
    let own = own_other_devices(inner).await.unwrap_or_default();
    let fetcher = PepBundles { inner: inner.clone() };
    let connected = inner.link.state().is_connected();
    let outcome =
        inner.omemo.encrypt(&targets, &own, text.as_bytes(), &fetcher).await.map_err(|error| match error {
            // Offline with no session yet: the bundles couldn't be read. Trying again online works.
            OmemoError::NoUsableDevices { skipped, .. }
                if !connected && skipped.iter().all(|s| matches!(s.reason, SkipReason::FetchFailed(_))) =>
            {
                XmppError::NotConnected
            }
            OmemoError::NoUsableDevices { jid, skipped } => {
                let undecided: Vec<UndecidedDevice> = skipped
                    .iter()
                    .filter_map(|s| match &s.reason {
                        SkipReason::Undecided { fingerprint } => Some(UndecidedDevice {
                            jid: s.device.jid.clone(),
                            device_id: s.device.device_id,
                            fingerprint: *fingerprint,
                        }),
                        _ => None,
                    })
                    .collect();
                if undecided.is_empty() {
                    XmppError::Encryption(EncryptionError::NoUsableDevices { jid })
                } else {
                    XmppError::Encryption(EncryptionError::UndecidedDevices { devices: undecided })
                }
            }
            OmemoError::NoRecipients => {
                let jid = recipients.first().cloned().unwrap_or_else(|| inner.me().clone());
                XmppError::Encryption(EncryptionError::NoDevices { jid })
            }
            other => super::engine_error(other),
        })?;
    let undecided: Vec<UndecidedDevice> = outcome
        .undecided()
        .map(|(device, fingerprint)| UndecidedDevice {
            jid: device.jid.clone(),
            device_id: device.device_id,
            fingerprint: *fingerprint,
        })
        .collect();
    if !undecided.is_empty() {
        // A new device of someone whose devices I verified: it could be theirs or anyone's. Ask
        // before sending, rather than send without it unnoticed.
        return Err(XmppError::Encryption(EncryptionError::UndecidedDevices { devices: undecided }));
    }
    for skipped in &outcome.skipped {
        if !matches!(skipped.reason, SkipReason::Distrusted) {
            tracing::debug!(device = skipped.device.device_id, "an OMEMO device can't get this message");
        }
    }
    Ok(outcome.encrypted.into())
}

fn unavailable(jid: &BareJid, error: XmppError) -> XmppError {
    match error {
        XmppError::NotConnected | XmppError::Timeout => {
            XmppError::Encryption(EncryptionError::DeviceListUnavailable { jid: jid.clone() })
        }
        other => other,
    }
}

/// The `<encryption/>` hint (XEP-0380) for clients that can't read OMEMO.
pub(crate) fn eme_hint() -> Element {
    xmpp_parsers::eme::ExplicitMessageEncryption { namespace: NS_OMEMO.to_owned(), name: Some("OMEMO".to_owned()) }
        .into()
}
