//! Encrypting what we send and decrypting what arrives, in either OMEMO version, and the
//! messages without payload that complete, move on and repair sessions.

use std::sync::Arc;

use jid::{BareJid, Jid};
use minidom::Element;
use xenia_omemo::sce::Envelope;
use xenia_omemo::{Decrypted, OmemoError, Outcome, Recipients, SkipReason, Version, parse_encrypted, v2};
use xmpp_parsers::message::{Message, MessageType};

use super::devices::{Devices, PepBundles, device_list, own_other_devices};
use crate::{
    account::Inner,
    error::{Result, XmppError},
    models::{DeviceTrust, EncryptionError, MessageEncryption, UndecidedDevice},
    payloads::{NS_FALLBACK, NS_REPLY, NS_RETRACT, StoreHint},
};

/// The namespace of OMEMO 0.3 payloads.
pub(crate) const NS_OMEMO: &str = "eu.siacs.conversations.axolotl";

/// What an incoming `<encrypted/>` element held.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Decoded {
    /// The text, and who sent it. An OMEMO 2 message also brings the elements its envelope
    /// protects ([`PROTECTED`]): only those count for it, never the copies beside it.
    Text { text: Option<String>, encryption: MessageEncryption, content: Option<Vec<Element>> },
    /// A key-transport or empty message: it moved a session along and has nothing to show.
    KeyTransport,
    /// Already decrypted once (an archive replay of a live message, or the other way round).
    /// The copy we stored the first time is the one to keep.
    Duplicate,
    /// Our own message, sent from this device: we don't encrypt for ourselves, the stored copy
    /// has the text.
    FromThisDevice,
    /// Encrypted for other devices only: this one wasn't among them.
    NotForThisDevice,
    /// Couldn't be read here; shown as such. With `retry`, it may still decrypt later: its
    /// session may arrive after it, or the engine was busy.
    Failed { retry: bool },
}

/// Whether a decryption that failed this way may work later.
fn retryable(error: &OmemoError) -> bool {
    matches!(
        error,
        OmemoError::BrokenSession { .. } | OmemoError::RateLimited { .. } | OmemoError::Storage(_) | OmemoError::Closed
    )
}

/// The elements an OMEMO 2 message carries inside its SCE envelope rather than beside it, so
/// that whoever relays it can't change or point elsewhere what was encrypted: corrections,
/// replies and their fallbacks, retractions and reactions. Other elements in an envelope are
/// ignored.
pub(crate) const PROTECTED: &[(&str, &str)] = &[
    ("replace", xmpp_parsers::ns::MESSAGE_CORRECT),
    ("reply", NS_REPLY),
    ("fallback", NS_FALLBACK),
    ("retract", NS_RETRACT),
    ("reactions", xmpp_parsers::ns::REACTIONS),
];

fn is_protected(element: &Element) -> bool {
    PROTECTED.iter().any(|(name, ns)| element.is(*name, *ns))
}

/// Who a message was addressed to, which an OMEMO 2 envelope must agree with: the room for
/// group messages, else the account it went to.
#[derive(Debug, Clone)]
pub(crate) struct Addressing {
    pub to: BareJid,
    pub group: bool,
}

/// Whether a message carries an OMEMO element of either version.
pub(crate) fn is_encrypted(message: &Message) -> bool {
    message.payloads.iter().any(|p| p.is("encrypted", NS_OMEMO) || p.is("encrypted", v2::NS))
}

/// Decrypts a message's OMEMO element from `sender` (their bare address; ours for copies of
/// what our other devices sent). A message can carry both versions, each for some of the
/// devices; the one with a key for this device is read, OMEMO 2 first.
///
/// Also says whether the message has an OMEMO 2 element for (or from) this device: then what
/// it protects counts only from inside the envelope, even when that can't be read (again).
///
/// With `known`, the message is stored readable already (an archive replay of what came live,
/// say): it isn't decrypted again. Its keys were used, and an old one reads as a broken session.
/// `repair` is off for retries, whose sessions were already repaired when they first failed.
pub(crate) async fn decrypt(
    inner: &Arc<Inner>,
    sender: &BareJid,
    message: &Message,
    to: &Addressing,
    known: bool,
    repair: bool,
) -> (Decoded, bool) {
    let own_id = inner.omemo.device_id();
    let enveloped = message
        .payloads
        .iter()
        .find(|p| p.is("encrypted", v2::NS))
        .filter(|_| inner.config.omemo2)
        .and_then(|element| v2::Encrypted::try_from(element.clone()).ok())
        .is_some_and(|e| e.key_for(inner.me(), own_id).is_some() || (sender == inner.me() && e.sid == own_id));
    if known {
        return (Decoded::Duplicate, enveloped);
    }
    (decode(inner, sender, message, to, repair).await, enveloped)
}

/// How often a room sender's device list is read again for a device it doesn't list yet.
const RECHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
/// How many accounts' last re-reads are remembered.
const MAX_RECHECKS: usize = 256;

/// In a room, a message's account comes from the room's word (occupant presence or ids), not
/// from the sender's own server. A device we know no identity for yet is only taken as that
/// account's when the account's own device list names it: read from the cache, and again
/// from the server (at most every half minute per account) when the cache doesn't.
pub(crate) async fn listed_by_its_account(inner: &Arc<Inner>, sender: &BareJid, message: &Message) -> bool {
    let sids: Vec<u32> = message
        .payloads
        .iter()
        .filter_map(|p| {
            if p.is("encrypted", v2::NS) {
                v2::Encrypted::try_from(p.clone()).ok().map(|e| e.sid)
            } else if p.is("encrypted", NS_OMEMO) {
                parse_encrypted(p.clone(), inner.omemo.config()).ok().map(|e| e.header.sid)
            } else {
                None
            }
        })
        .collect();
    let Ok(known) = inner.omemo.devices(sender).await else { return false };
    let new: Vec<u32> = sids.into_iter().filter(|sid| !known.iter().any(|d| d.device_id == *sid)).collect();
    if new.is_empty() {
        return true;
    }
    let listed = |devices: &Devices| new.iter().all(|sid| devices.contains(*sid));
    if device_list(inner, sender, false).await.is_ok_and(|devices| listed(&devices)) {
        return true;
    }
    let now = std::time::Instant::now();
    {
        let mut rt = inner.rt();
        if rt.device_lists_checked.get(sender).is_some_and(|last| now.duration_since(*last) < RECHECK_INTERVAL) {
            return false;
        }
        if rt.device_lists_checked.len() >= MAX_RECHECKS {
            rt.device_lists_checked.retain(|_, last| now.duration_since(*last) < RECHECK_INTERVAL);
        }
        if rt.device_lists_checked.len() < MAX_RECHECKS {
            rt.device_lists_checked.insert(sender.clone(), now);
        }
    }
    device_list(inner, sender, true).await.is_ok_and(|devices| listed(&devices))
}

async fn decode(inner: &Arc<Inner>, sender: &BareJid, message: &Message, to: &Addressing, repair: bool) -> Decoded {
    let own_id = inner.omemo.device_id();
    let current = message
        .payloads
        .iter()
        .find(|p| p.is("encrypted", v2::NS))
        .filter(|_| inner.config.omemo2)
        .map(|element| v2::Encrypted::try_from(element.clone()));
    let legacy = message
        .payloads
        .iter()
        .find(|p| p.is("encrypted", NS_OMEMO))
        .map(|element| parse_encrypted(element.clone(), inner.omemo.config()));
    let from_this_device = sender == inner.me()
        && (matches!(&current, Some(Ok(e)) if e.sid == own_id)
            || matches!(&legacy, Some(Ok(e)) if e.header.sid == own_id));
    if from_this_device {
        return Decoded::FromThisDevice;
    }
    if let Some(Ok(encrypted)) = &current
        && encrypted.key_for(inner.me(), own_id).is_some()
    {
        return decrypt_v2(inner, sender, encrypted, to, repair).await;
    }
    if let Some(Ok(encrypted)) = &legacy
        && encrypted.header.keys.iter().any(|key| key.rid == own_id)
    {
        return decrypt_v03(inner, sender, encrypted, repair).await;
    }
    if matches!(current, Some(Err(_))) || matches!(legacy, Some(Err(_))) {
        tracing::info!("dropping a malformed OMEMO element");
        return Decoded::Failed { retry: false };
    }
    // A message without payload for other devices (an empty message answering a session, seen
    // as a carbon or in the archive) has nothing for this one.
    // An OMEMO 2 element counts here even when this device doesn't speak OMEMO 2.
    let payload =
        message.payloads.iter().any(|p| p.is("encrypted", v2::NS) && p.get_child("payload", v2::NS).is_some())
            || matches!(&legacy, Some(Ok(e)) if e.payload.is_some());
    if payload { Decoded::NotForThisDevice } else { Decoded::KeyTransport }
}

async fn decrypt_v03(
    inner: &Arc<Inner>,
    sender: &BareJid,
    encrypted: &xenia_omemo::Encrypted,
    repair: bool,
) -> Decoded {
    let decrypted = inner.omemo.decrypt(sender, encrypted).await;
    match after_decryption(inner, sender, encrypted.header.sid, Version::V03, decrypted, repair) {
        Ok((plaintext, info)) => text(plaintext, info),
        Err(decoded) => decoded,
    }
}

async fn decrypt_v2(
    inner: &Arc<Inner>,
    sender: &BareJid,
    encrypted: &v2::Encrypted,
    to: &Addressing,
    repair: bool,
) -> Decoded {
    let decrypted = inner.omemo.decrypt_v2(sender, encrypted).await;
    let (plaintext, info) = match after_decryption(inner, sender, encrypted.sid, Version::V2, decrypted, repair) {
        Ok(decrypted) => decrypted,
        Err(decoded) => return decoded,
    };
    let envelope = match Envelope::parse(&plaintext).and_then(|envelope| {
        envelope.check(sender, &to.to, to.group)?;
        Ok(envelope)
    }) {
        Ok(envelope) => envelope,
        Err(error) => {
            tracing::info!(%error, "refusing an OMEMO 2 envelope");
            return Decoded::Failed { retry: false };
        }
    };
    let body = envelope.body_text();
    let content: Vec<Element> = envelope.content.into_iter().filter(is_protected).collect();
    // An envelope with neither (XEP-0384's empty SCE payload) shows nothing.
    if body.is_none() && content.is_empty() {
        return Decoded::KeyTransport;
    }
    Decoded::Text { text: body, encryption: encryption(info), content: Some(content) }
}

/// What a successful decryption said about the sender, for the message's marks.
#[derive(Clone, Copy)]
struct DecryptedInfo {
    sender_device: u32,
    trust: DeviceTrust,
}

fn encryption(info: DecryptedInfo) -> MessageEncryption {
    MessageEncryption {
        sender_device: Some(info.sender_device),
        sender_trust: Some(info.trust),
        failed: false,
        retrying: false,
    }
}

fn text(plaintext: Vec<u8>, info: DecryptedInfo) -> Decoded {
    match String::from_utf8(plaintext) {
        Ok(text) => Decoded::Text { text: Some(text), encryption: encryption(info), content: None },
        Err(_) => Decoded::Failed { retry: false },
    }
}

/// Follows up a decryption in either version: tells the app about new sessions, republishes
/// a bundle whose prekey got used, answers with an empty message when the session wants one,
/// and repairs a broken session. Returns the plaintext to show, or what to make of the
/// message instead.
fn after_decryption(
    inner: &Arc<Inner>,
    sender: &BareJid,
    sender_device: u32,
    version: Version,
    decrypted: std::result::Result<Decrypted, OmemoError>,
    repair: bool,
) -> std::result::Result<(Vec<u8>, DecryptedInfo), Decoded> {
    match decrypted {
        Ok(decrypted) => {
            if decrypted.new_session {
                // A device started (or restarted) a session with us: its state changed, and
                // what it sent before that couldn't be read may be readable now.
                inner.emit(crate::models::XmppEvent::DevicesChanged { jid: sender.clone() });
                crate::chat::retry_decryptions_soon(inner);
            }
            if decrypted.republish_bundle {
                super::devices::republish_bundle_soon(inner, version);
            }
            if decrypted.needs_reply {
                let (inner, jid) = (inner.clone(), sender.clone());
                inner.spawner().spawn(async move { send_empty(&inner, &jid, sender_device, version).await });
            }
            let info =
                DecryptedInfo { sender_device: decrypted.sender_device, trust: DeviceTrust::from(decrypted.trust) };
            decrypted.plaintext.map(|plaintext| (plaintext, info)).ok_or(Decoded::KeyTransport)
        }
        Err(OmemoError::Duplicate) => Err(Decoded::Duplicate),
        Err(OmemoError::BrokenSession { .. }) if !repair => Err(Decoded::Failed { retry: true }),
        Err(OmemoError::BrokenSession { jid, device_id }) => {
            tracing::info!(device_id, ?version, "OMEMO session broken; rebuilding it");
            let inner = inner.clone();
            inner.spawner().spawn(async move {
                // Only for devices the account lists: anyone can send under made-up ids.
                match device_list(&inner, &jid, false).await {
                    Ok(listed) if listed.contains(device_id) => self::repair(&inner, &jid, device_id, version).await,
                    _ => tracing::info!(device_id, "not rebuilding a session with an unlisted device"),
                }
            });
            Err(Decoded::Failed { retry: true })
        }
        Err(error @ OmemoError::Undecryptable { .. }) => {
            // OMEMO 2 leaves rebuilding to the person (`reset_omemo_session`).
            tracing::info!(%error, "an OMEMO 2 message doesn't decrypt");
            Err(Decoded::Failed { retry: false })
        }
        Err(error) => {
            tracing::info!(%error, "couldn't decrypt an OMEMO message");
            Err(Decoded::Failed { retry: retryable(&error) })
        }
    }
}

/// How often this device introduces itself to one contact.
const INTRODUCTION_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// A contact wrote to my devices without this one: their client hasn't seen it in my device
/// list. A message without payload from it to each of their devices starts sessions both ways,
/// and their clients read my device list again on a message from a device they don't know.
pub(crate) fn introduce(inner: &Arc<Inner>, jid: &BareJid) {
    let now = std::time::Instant::now();
    {
        let mut rt = inner.rt();
        if rt.introduced.get(jid).is_some_and(|last| now.duration_since(*last) < INTRODUCTION_INTERVAL) {
            return;
        }
        rt.introduced.retain(|_, last| now.duration_since(*last) < INTRODUCTION_INTERVAL);
        rt.introduced.insert(jid.clone(), now);
    }
    let (inner, jid) = (inner.clone(), jid.clone());
    inner.spawner().spawn(async move {
        let Ok(devices) = device_list(&inner, &jid, false).await else { return };
        let plan = choose_versions(&[(jid.clone(), devices)]);
        let fetcher = PepBundles { inner: inner.clone() };
        match inner.omemo.encrypt_empty(&plan, &fetcher).await {
            Ok(outcome) => send_key_transport(&inner, &jid, outcome).await,
            Err(error) => tracing::info!(%error, "couldn't introduce this OMEMO device"),
        }
    });
}

fn single(jid: &BareJid, device_id: u32, version: Version) -> Recipients {
    let accounts = vec![(jid.clone(), vec![device_id])];
    match version {
        Version::V03 => Recipients { v03: accounts, v2: Vec::new() },
        Version::V2 => Recipients { v03: Vec::new(), v2: accounts },
    }
}

/// Sends a device a message without payload, so its session moves on (XEP-0384 v0.9 §6).
pub(crate) async fn send_empty(inner: &Arc<Inner>, jid: &BareJid, device_id: u32, version: Version) {
    let fetcher = PepBundles { inner: inner.clone() };
    match inner.omemo.encrypt_empty(&single(jid, device_id, version), &fetcher).await {
        Ok(outcome) => send_key_transport(inner, jid, outcome).await,
        Err(error) => tracing::info!(%error, "couldn't answer an OMEMO session"),
    }
}

/// Replaces a session and sends the device a message without payload, so it starts over too.
pub(crate) async fn repair(inner: &Arc<Inner>, jid: &BareJid, device_id: u32, version: Version) {
    let fetcher = PepBundles { inner: inner.clone() };
    match inner.omemo.rebuild(jid, device_id, version, &fetcher).await {
        Ok(Some(outcome)) => send_key_transport(inner, jid, outcome).await,
        Ok(None) => {}
        Err(error) => tracing::info!(%error, "couldn't rebuild an OMEMO session"),
    }
}

async fn send_key_transport(inner: &Inner, to: &BareJid, outcome: Outcome) {
    let mut message = Message::new(Some(Jid::from(to.clone())));
    message.type_ = MessageType::Chat;
    message.id = Some(xmpp_parsers::message::Id(crate::util::new_id()));
    if let Some(encrypted) = outcome.v03 {
        message.payloads.push(encrypted.into());
    }
    if let Some(encrypted) = outcome.v2 {
        message.payloads.push(encrypted.into());
    }
    message.payloads.push(StoreHint.into());
    // For one device: no carbon copies to the others (XEP-0280 §7).
    message.payloads.push(Element::builder("private", "urn:xmpp:carbons:2").build());
    if let Err(error) = inner.link.send(message).await {
        tracing::info!(%error, "couldn't send an OMEMO key transport");
    }
}

/// Which version each device gets: OMEMO 2 for every device in an OMEMO 2 list, OMEMO 0.3 only
/// for devices in no other list, all in one `<message>`. One device without OMEMO 2 doesn't
/// bring the others down to 0.3, and the engine never gives a device known to speak OMEMO 2
/// (listed, or heard, any time before) the older version, whatever the lists say now.
pub(crate) fn choose_versions(accounts: &[(BareJid, Devices)]) -> Recipients {
    let mut recipients = Recipients::default();
    for (jid, devices) in accounts {
        let only_v03: Vec<u32> = devices.v03.iter().copied().filter(|id| !devices.v2.contains(id)).collect();
        if !devices.v2.is_empty() {
            recipients.v2.push((jid.clone(), devices.v2.clone()));
        }
        if !only_v03.is_empty() {
            recipients.v03.push((jid.clone(), only_v03));
        }
    }
    recipients
}

/// The version a conversation uses, from its accounts' devices (ours included): OMEMO 2 when
/// every device gets it, OMEMO 0.3 when any falls back to it.
pub(crate) fn conversation_version(accounts: &[(BareJid, Devices)]) -> Version {
    let recipients = choose_versions(accounts);
    if recipients.v03.is_empty() && !recipients.v2.is_empty() { Version::V2 } else { Version::V03 }
}

/// Who an encrypted stanza is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// Every device: a message, whose OMEMO 0.3 payload is its body.
    Everyone,
    /// OMEMO 2 devices only: a stanza without a body of its own (a retraction, reactions),
    /// which OMEMO 0.3 devices read from the copies of its elements beside the encryption.
    Omemo2Only,
}

/// An encrypted stanza's OMEMO elements.
#[derive(Debug)]
pub(crate) struct Sealed {
    /// The `<encrypted/>` elements, one per version used.
    pub elements: Vec<Element>,
    /// The version for the hint.
    pub version: Version,
    /// Some devices read the stanza through OMEMO 0.3 (or, for [`Reach::Omemo2Only`], not
    /// encrypted at all): the protected elements must go beside the encryption too.
    pub legacy: bool,
}

/// Encrypts `body` and `content` (elements from [`PROTECTED`]) for every device of
/// `recipients` and our own other devices; `addressee` is the account or room the message goes
/// to. OMEMO 2 devices get both in the SCE envelope; OMEMO 0.3 devices get the body. `None`
/// for [`Reach::Omemo2Only`] when no device has OMEMO 2. Fails rather than leave anyone out
/// silently: no devices, only unusable ones, or new devices waiting for the person's decision.
pub(crate) async fn encrypt(
    inner: &Arc<Inner>,
    recipients: &[BareJid],
    body: Option<&str>,
    content: &[Element],
    addressee: &BareJid,
    reach: Reach,
) -> Result<Option<Sealed>> {
    let mut targets = Vec::with_capacity(recipients.len() + 1);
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
    if !own.is_empty() {
        targets.push((inner.me().clone(), own));
    }
    let mut plan = choose_versions(&targets);
    let mut legacy_elsewhere = false;
    if reach == Reach::Omemo2Only {
        legacy_elsewhere = !plan.v03.is_empty();
        plan.v03.clear();
        if plan.v2.is_empty() {
            return Ok(None);
        }
    }
    let mut envelope = match body {
        Some(text) => Envelope::body(text, inner.me(), addressee),
        None => Envelope {
            content: Vec::new(),
            from: Some(Jid::from(inner.me().clone())),
            to: Some(Jid::from(addressee.clone())),
        },
    };
    envelope.content.extend(content.iter().cloned());
    let envelope = envelope.seal();
    let text = body.unwrap_or_default();
    let fetcher = PepBundles { inner: inner.clone() };
    let connected = inner.link.state().is_connected();
    let outcome = inner.omemo.encrypt_message(&plan, text.as_bytes(), &envelope, &fetcher).await.map_err(|error| {
        match error {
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
        }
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
    let legacy = legacy_elsewhere || outcome.v03.is_some();
    let version = if outcome.v03.is_some() { Version::V03 } else { Version::V2 };
    let mut elements = Vec::with_capacity(2);
    if let Some(encrypted) = outcome.v03 {
        elements.push(encrypted.into());
    }
    if let Some(encrypted) = outcome.v2 {
        elements.push(encrypted.into());
    }
    Ok(Some(Sealed { elements, version, legacy }))
}

fn unavailable(jid: &BareJid, error: XmppError) -> XmppError {
    match error {
        XmppError::NotConnected | XmppError::Timeout => {
            XmppError::Encryption(EncryptionError::DeviceListUnavailable { jid: jid.clone() })
        }
        other => other,
    }
}

/// The `<encryption/>` hint (XEP-0380) for clients that can't read OMEMO. A message with both
/// versions names OMEMO 0.3, which more clients know.
pub(crate) fn eme_hint(version: Version) -> Element {
    xmpp_parsers::eme::ExplicitMessageEncryption {
        namespace: version.namespace().to_owned(),
        name: Some(match version {
            Version::V03 => "OMEMO".to_owned(),
            Version::V2 => "OMEMO 2".to_owned(),
        }),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jid(text: &str) -> BareJid {
        BareJid::new(text).expect("jid")
    }

    fn devices(v03: &[u32], v2: &[u32]) -> Devices {
        Devices { v03: v03.to_vec(), v2: v2.to_vec() }
    }

    #[test]
    fn everyone_on_omemo_2_gets_omemo_2() {
        let accounts = vec![(jid("bob@x"), devices(&[1, 2], &[1, 2])), (jid("me@x"), devices(&[], &[3]))];
        let plan = choose_versions(&accounts);
        assert!(plan.v03.is_empty());
        assert_eq!(plan.v2, vec![(jid("bob@x"), vec![1, 2]), (jid("me@x"), vec![3])]);
        assert_eq!(conversation_version(&accounts), Version::V2);
    }

    // Any member of a group, or a server editing one device list, used to bring every device
    // of the conversation down to OMEMO 0.3.
    #[test]
    fn a_device_without_omemo_2_gets_0_3_and_everyone_else_keeps_omemo_2() {
        let accounts = vec![(jid("bob@x"), devices(&[1, 2], &[1])), (jid("me@x"), devices(&[3], &[3]))];
        let plan = choose_versions(&accounts);
        assert_eq!(plan.v2, vec![(jid("bob@x"), vec![1]), (jid("me@x"), vec![3])]);
        assert_eq!(plan.v03, vec![(jid("bob@x"), vec![2])]);
        assert_eq!(conversation_version(&accounts), Version::V03, "shown as falling back");
    }
}
