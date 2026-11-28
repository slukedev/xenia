//! A stand-in for PEP: devices publish bundles here and fetch each other's.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use xenia_omemo::{BareJid, Bundle, BundleFetcher, Encrypted, FetchError, Omemo, OmemoConfig, v2};

pub fn jid(text: &str) -> BareJid {
    BareJid::new(text).expect("valid jid")
}

#[derive(Default)]
pub struct Directory {
    bundles: Mutex<HashMap<(BareJid, u32), Bundle>>,
    bundles_v2: Mutex<HashMap<(BareJid, u32), v2::Bundle>>,
    failing: Mutex<Vec<(BareJid, u32)>>,
    fetches: AtomicUsize,
}

impl Directory {
    pub async fn publish(&self, device: &Omemo) {
        let bundle = device.own_bundle().await.expect("own bundle");
        self.put(device.own_jid().clone(), device.device_id(), bundle);
        let bundle = device.own_bundle_v2().await.expect("own bundle");
        self.put_v2(device.own_jid().clone(), device.device_id(), bundle);
    }

    pub fn put_v2(&self, jid: BareJid, device_id: u32, bundle: v2::Bundle) {
        self.bundles_v2.lock().expect("lock").insert((jid, device_id), bundle);
    }

    pub fn get_v2(&self, jid: &BareJid, device_id: u32) -> Option<v2::Bundle> {
        self.bundles_v2.lock().expect("lock").get(&(jid.clone(), device_id)).cloned()
    }

    pub fn put(&self, jid: BareJid, device_id: u32, bundle: Bundle) {
        self.bundles.lock().expect("lock").insert((jid, device_id), bundle);
    }

    pub fn get(&self, jid: &BareJid, device_id: u32) -> Option<Bundle> {
        self.bundles.lock().expect("lock").get(&(jid.clone(), device_id)).cloned()
    }

    pub fn fail(&self, jid: BareJid, device_id: u32) {
        self.failing.lock().expect("lock").push((jid, device_id));
    }

    pub fn fetches(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl BundleFetcher for Directory {
    async fn fetch_bundle(&self, jid: &BareJid, device_id: u32) -> Result<Option<Bundle>, FetchError> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        if self.failing.lock().expect("lock").contains(&(jid.clone(), device_id)) {
            return Err("remote-server-timeout".into());
        }
        Ok(self.get(jid, device_id))
    }

    async fn fetch_bundle_v2(&self, jid: &BareJid, device_id: u32) -> Result<Option<v2::Bundle>, FetchError> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        if self.failing.lock().expect("lock").contains(&(jid.clone(), device_id)) {
            return Err("remote-server-timeout".into());
        }
        Ok(self.get_v2(jid, device_id))
    }
}

pub async fn device(account: &str, directory: &Directory) -> Omemo {
    device_with(account, directory, OmemoConfig::default()).await
}

pub async fn device_with(account: &str, directory: &Directory, config: OmemoConfig) -> Omemo {
    let omemo =
        Omemo::open_with_config(xenia_omemo::StoreLocation::InMemory, jid(account), config).await.expect("opens");
    directory.publish(&omemo).await;
    omemo
}

/// Sends `text` from `sender` to every device in `to` (and to the sender's `own`
/// other devices), panicking if anything is left out.
pub async fn send(sender: &Omemo, to: &[&Omemo], own: &[&Omemo], text: &str, directory: &Directory) -> Encrypted {
    let mut recipients: Vec<(BareJid, Vec<u32>)> = Vec::new();
    for device in to {
        match recipients.iter_mut().find(|(jid, _)| jid == device.own_jid()) {
            Some((_, ids)) => ids.push(device.device_id()),
            None => recipients.push((device.own_jid().clone(), vec![device.device_id()])),
        }
    }
    let own: Vec<u32> = own.iter().map(|device| device.device_id()).collect();
    let outcome = sender.encrypt(&recipients, &own, text.as_bytes(), directory).await.expect("encrypts");
    assert!(outcome.skipped.is_empty(), "skipped: {:?}", outcome.skipped);
    outcome.encrypted
}

pub async fn read(receiver: &Omemo, sender: &Omemo, encrypted: &Encrypted) -> String {
    let decrypted = receiver.decrypt(sender.own_jid(), encrypted).await.expect("decrypts");
    String::from_utf8(decrypted.plaintext.expect("has a payload")).expect("utf-8")
}

pub fn key_for(encrypted: &Encrypted, device: &Omemo) -> Option<bool> {
    encrypted.header.keys.iter().find(|key| key.rid == device.device_id()).map(|key| key.prekey)
}

/// The OMEMO 2 counterparts of [`send`], [`read`] and [`key_for`]. The plaintext is an SCE
/// envelope with the text as its body.
pub async fn send_v2(
    sender: &Omemo,
    to: &[&Omemo],
    own: &[&Omemo],
    text: &str,
    directory: &Directory,
) -> v2::Encrypted {
    let mut recipients: Vec<(BareJid, Vec<u32>)> = Vec::new();
    for device in to {
        match recipients.iter_mut().find(|(jid, _)| jid == device.own_jid()) {
            Some((_, ids)) => ids.push(device.device_id()),
            None => recipients.push((device.own_jid().clone(), vec![device.device_id()])),
        }
    }
    let own: Vec<u32> = own.iter().map(|device| device.device_id()).collect();
    let addressee = to.first().map_or_else(|| sender.own_jid().clone(), |device| device.own_jid().clone());
    let envelope = xenia_omemo::sce::Envelope::body(text, sender.own_jid(), &addressee);
    let sealed = envelope.seal(&mut rand::TryRngCore::unwrap_err(rand::rngs::OsRng));
    let outcome = sender.encrypt_v2(&recipients, &own, &sealed, directory).await.expect("encrypts");
    assert!(outcome.skipped.is_empty(), "skipped: {:?}", outcome.skipped);
    outcome.encrypted
}

pub async fn read_v2(receiver: &Omemo, sender: &Omemo, encrypted: &v2::Encrypted) -> String {
    let decrypted = receiver.decrypt_v2(sender.own_jid(), encrypted).await.expect("decrypts");
    assert_eq!(decrypted.version, xenia_omemo::Version::V2);
    let envelope =
        xenia_omemo::sce::Envelope::parse(&decrypted.plaintext.expect("has a payload")).expect("an envelope");
    envelope.body_text().expect("a body")
}

pub fn key_v2(encrypted: &v2::Encrypted, device: &Omemo) -> Option<bool> {
    encrypted.key_for(device.own_jid(), device.device_id()).map(|key| key.kex)
}
