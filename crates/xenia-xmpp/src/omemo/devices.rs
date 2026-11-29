//! Device lists and bundles on PEP, for both OMEMO versions: publishing ours, following
//! contacts' (through `+notify` and on demand), and fetching bundles for the engine.

use std::sync::Arc;

use async_trait::async_trait;
use jid::BareJid;
use minidom::Element;
use xenia_omemo::{Bundle, BundleFetcher, DEVICE_LIST_NODE, Device, DeviceList, FetchError, Version, bundle_node, v2};

use crate::{
    account::Inner,
    error::{Result, XmppError},
    models::XmppEvent,
    pep, store,
    util::now_ms,
};

/// Device lists are public: anyone may start a session with us (XEP-0384 §5.3). One item,
/// the current one.
const PUBLIC_SINGLE_ITEM: &[(&str, &str)] = &[("pubsub#access_model", "open"), ("pubsub#max_items", "1")];
/// OMEMO 2 keeps every device's bundle as its own item of one public node (XEP-0384 v0.9 §5.3.2).
const PUBLIC_ITEM_PER_DEVICE: &[(&str, &str)] = &[("pubsub#access_model", "open"), ("pubsub#max_items", "max")];

/// An account's published devices, in each version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Devices {
    pub v03: Vec<u32>,
    pub v2: Vec<u32>,
}

impl Devices {
    /// Every device id, once.
    pub fn all(&self) -> Vec<u32> {
        let mut all: Vec<u32> = self.v03.iter().chain(&self.v2).copied().collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    pub fn is_empty(&self) -> bool {
        self.v03.is_empty() && self.v2.is_empty()
    }

    pub fn contains(&self, device_id: u32) -> bool {
        self.v03.contains(&device_id) || self.v2.contains(&device_id)
    }

    /// The versions whose lists name a device.
    pub fn versions_of(&self, device_id: u32) -> Vec<Version> {
        let mut versions = Vec::new();
        if self.v03.contains(&device_id) {
            versions.push(Version::V03);
        }
        if self.v2.contains(&device_id) {
            versions.push(Version::V2);
        }
        versions
    }

    pub fn without(mut self, device_id: u32) -> Self {
        self.v03.retain(|id| *id != device_id);
        self.v2.retain(|id| *id != device_id);
        self
    }
}

/// The versions this device speaks.
pub(crate) fn versions(inner: &Inner) -> &'static [Version] {
    if inner.config.omemo2 { &[Version::V03, Version::V2] } else { &[Version::V03] }
}

fn node(version: Version) -> &'static str {
    match version {
        Version::V03 => DEVICE_LIST_NODE,
        Version::V2 => v2::DEVICES_NODE,
    }
}

fn parse_ids(payload: Element, version: Version) -> Option<Vec<u32>> {
    match version {
        Version::V03 => DeviceList::try_from(payload).ok().map(|list| list.devices.into_iter().map(|d| d.id).collect()),
        Version::V2 => v2::DeviceList::try_from(payload).ok().map(|list| list.devices),
    }
}

/// The most device ids read from one list node. Far more than any account has; a list longer
/// than this is only ever read, never published back, so nothing past it is lost.
const MAX_READ_DEVICES: usize = 1024;

/// A device list as published: valid, distinct ids in published order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Listed {
    pub ids: Vec<u32>,
    /// Every entry was read (the list has at most [`MAX_READ_DEVICES`]).
    pub complete: bool,
}

/// Reads the device ids from a fetched or pushed device list node; `None` when no item holds a
/// list of this version. Junk items and entries are skipped.
pub(crate) fn parse_device_list(items: Vec<(Option<String>, Element)>, version: Version) -> Option<Listed> {
    // Conversations and everyone after it publish one item, "current"; take that first.
    let mut items = items;
    items.sort_by_key(|(id, _)| id.as_deref() != Some("current"));
    items.into_iter().find_map(|(_, payload)| {
        let parsed = parse_ids(payload, version)?;
        let mut seen = std::collections::HashSet::new();
        let mut ids = Vec::new();
        let mut complete = true;
        for id in parsed.into_iter().filter(|id| *id != 0) {
            if ids.len() == MAX_READ_DEVICES {
                complete = false;
                break;
            }
            if seen.insert(id) {
                ids.push(id);
            }
        }
        Some(Listed { ids, complete })
    })
}

/// The ids kept of a list, at most what the store keeps per account: the `preferred` ones
/// (ours, and devices already known) first, then the others in published order. Capping by
/// value instead would let anyone who can add entries push known devices out.
pub(crate) fn cap_devices(ids: &[u32], preferred: &std::collections::HashSet<u32>) -> Vec<u32> {
    let (mut kept, others): (Vec<u32>, Vec<u32>) = ids.iter().partition(|id| preferred.contains(id));
    kept.extend(others);
    kept.truncate(store::MAX_DEVICES_PER_ACCOUNT);
    kept
}

/// Whether our own published list needs our device added: only when it was read in full, so
/// a list too long to read is never replaced by the part of it we saw.
pub(crate) fn needs_us(listed: &Listed, own: u32) -> bool {
    listed.complete && !listed.ids.contains(&own)
}

async fn fetch_list(inner: &Inner, jid: Option<&BareJid>, version: Version) -> Result<Option<Listed>> {
    match pep::items(inner, jid, node(version), None, None).await {
        Ok(items) => Ok(Some(parse_device_list(items, version).unwrap_or(Listed { ids: Vec::new(), complete: true }))),
        // No node, no such account, or no PEP there: no devices published.
        Err(XmppError::NotFound | XmppError::Unsupported { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Stores a device list, capped (see [`cap_devices`]), and tells the app when it changed.
/// Returns the ids stored.
async fn remember(inner: &Inner, jid: &BareJid, version: Version, devices: &[u32]) -> Result<Vec<u32>> {
    let mut preferred = std::collections::HashSet::new();
    if devices.len() > store::MAX_DEVICES_PER_ACCOUNT {
        let key = jid.to_string();
        let cached: Vec<u32> = inner
            .store
            .call(move |c| {
                Ok(store::device_list(c, &key, Version::V03)?
                    .into_iter()
                    .chain(store::device_list(c, &key, Version::V2)?)
                    .flatten()
                    .collect())
            })
            .await?;
        preferred.extend(cached);
        if let Ok(known) = inner.omemo.devices(jid).await {
            preferred.extend(known.iter().map(|device| device.device_id));
        }
        if jid == inner.me() {
            preferred.insert(inner.omemo.device_id());
        }
    }
    let kept = cap_devices(devices, &preferred);
    if version == Version::V2
        && let Err(error) = inner.omemo.note_omemo2_devices(jid, &kept).await
    {
        tracing::info!(%error, "couldn't note OMEMO 2 devices");
    }
    let (key, stored) = (jid.to_string(), kept.clone());
    let now = now_ms();
    let changed = inner.store.call(move |c| store::set_device_list(c, &key, version, &stored, now)).await?;
    if changed {
        inner.emit(XmppEvent::DevicesChanged { jid: jid.clone() });
    }
    Ok(kept)
}

async fn version_list(inner: &Inner, jid: &BareJid, version: Version, refresh: bool) -> Result<Vec<u32>> {
    let key = jid.to_string();
    if !refresh && let Some(cached) = inner.store.call(move |c| store::device_list(c, &key, version)).await? {
        return Ok(cached);
    }
    let own = jid == inner.me();
    let fetched = fetch_list(inner, (!own).then_some(jid), version).await?.unwrap_or_default();
    remember(inner, jid, version, &fetched.ids).await
}

/// An account's devices in each version this device speaks: from the cache, else (or with
/// `refresh`) from its PEP nodes.
pub(crate) async fn device_list(inner: &Inner, jid: &BareJid, refresh: bool) -> Result<Devices> {
    let mut devices = Devices::default();
    for &version in versions(inner) {
        let list = version_list(inner, jid, version, refresh).await?;
        match version {
            Version::V03 => devices.v03 = list,
            Version::V2 => devices.v2 = list,
        }
    }
    Ok(devices)
}

/// The devices as last seen, without asking the server; `None` when neither list was read.
pub(crate) async fn cached_device_list(inner: &Inner, jid: &BareJid) -> Result<Option<Devices>> {
    let key = jid.to_string();
    let omemo2 = inner.config.omemo2;
    inner
        .store
        .call(move |c| {
            let v03 = store::device_list(c, &key, Version::V03)?;
            let v2 = if omemo2 { store::device_list(c, &key, Version::V2)? } else { None };
            Ok((v03.is_some() || v2.is_some())
                .then(|| Devices { v03: v03.unwrap_or_default(), v2: v2.unwrap_or_default() }))
        })
        .await
}

/// Our other devices, as last published.
pub(crate) async fn own_other_devices(inner: &Inner) -> Result<Devices> {
    let own = inner.omemo.device_id();
    Ok(device_list(inner, inner.me(), false).await?.without(own))
}

pub(crate) async fn publish_bundle(inner: &Inner, version: Version) -> Result<()> {
    let device_id = inner.omemo.device_id();
    match version {
        Version::V03 => {
            let bundle = inner.omemo.own_bundle().await.map_err(super::engine_error)?;
            pep::publish(inner, &bundle_node(device_id), Some("current"), bundle.into(), PUBLIC_SINGLE_ITEM).await
        }
        Version::V2 if inner.config.omemo2 => {
            let bundle = inner.omemo.own_bundle_v2().await.map_err(super::engine_error)?;
            let id = device_id.to_string();
            pep::publish(inner, v2::BUNDLES_NODE, Some(&id), bundle.into(), PUBLIC_ITEM_PER_DEVICE).await
        }
        Version::V2 => Ok(()),
    }
}

/// How long a bundle republish waits for more: a burst of new sessions (an archive catch-up,
/// or someone making up devices) publishes once.
const REPUBLISH_GATHER: std::time::Duration = std::time::Duration::from_secs(1);

/// Publishes our bundle again soon, once for any number of calls in the meantime.
pub(crate) fn republish_bundle_soon(inner: &Arc<Inner>, version: Version) {
    if !inner.rt().bundles_pending.insert(version) {
        return;
    }
    let inner = inner.clone();
    inner.spawner().spawn(async move {
        tokio::time::sleep(REPUBLISH_GATHER).await;
        inner.rt().bundles_pending.remove(&version);
        if let Err(error) = publish_bundle(&inner, version).await {
            tracing::info!(%error, "couldn't republish our OMEMO bundle");
        }
    });
}

async fn publish_list(inner: &Inner, version: Version) -> Result<()> {
    let current = fetch_list(inner, None, version).await?;
    let listed = current.clone().unwrap_or(Listed { ids: Vec::new(), complete: true });
    if !needs_us(&listed, inner.omemo.device_id()) {
        if !listed.complete {
            tracing::warn!(?version, "our OMEMO device list is too long to republish");
        }
        return remember(inner, inner.me(), version, &listed.ids).await.map(|_| ());
    }
    let devices = listed.ids;
    let update: Option<Element> = match version {
        Version::V03 => {
            let list = DeviceList { devices: devices.iter().map(|&id| Device { id }).collect() };
            inner.omemo.own_device_list_update(current.is_some().then_some(&list)).map(Into::into)
        }
        Version::V2 => {
            let list = v2::DeviceList { devices: devices.clone() };
            inner.omemo.own_device_list_update_v2(current.is_some().then_some(&list)).map(Into::into)
        }
    };
    let published = match update {
        Some(update) => {
            pep::publish(inner, node(version), Some("current"), update.clone(), PUBLIC_SINGLE_ITEM).await?;
            parse_ids(update, version).unwrap_or_default()
        }
        None => devices,
    };
    remember(inner, inner.me(), version, &published).await.map(|_| ())
}

/// After every new session, for each version: our bundle, then our device in our device list
/// (merged with the others there), all public. Both lists name this device by the same id,
/// as Gajim does: it is one device with one identity key, and clients that speak both
/// versions see it once. Housekeeping that changes a bundle publishes it again.
pub(crate) async fn publish_own(inner: &Inner) -> Result<()> {
    inner.omemo.maintain().await.map_err(super::engine_error)?;
    // The bundle first: a list that names us before it is there has others skip us.
    for &version in versions(inner) {
        publish_bundle(inner, version).await?;
        publish_list(inner, version).await?;
    }
    Ok(())
}

/// Housekeeping, about daily: rotates signed prekeys and refills one-time prekeys, and
/// publishes the bundles that changed.
pub(crate) async fn maintain(inner: &Inner) -> Result<()> {
    for version in inner.omemo.maintain().await.map_err(super::engine_error)? {
        publish_bundle(inner, version).await?;
    }
    Ok(())
}

/// The version a device list node is for.
pub(crate) fn list_version(node: &str) -> Option<Version> {
    match node {
        DEVICE_LIST_NODE => Some(Version::V03),
        v2::DEVICES_NODE => Some(Version::V2),
        _ => None,
    }
}

/// A device list pushed to us (we advertise `+notify` for both).
pub(crate) async fn on_device_list_event(
    inner: &Arc<Inner>,
    from: &BareJid,
    version: Version,
    items: Vec<(Option<String>, Element)>,
) {
    if !versions(inner).contains(&version) {
        return;
    }
    let Some(listed) = parse_device_list(items, version) else { return };
    let own = from == inner.me();
    let missing_ourselves = own && needs_us(&listed, inner.omemo.device_id());
    if let Err(error) = remember(inner, from, version, &listed.ids).await {
        tracing::debug!(%error, "couldn't store a device list");
    }
    if missing_ourselves {
        // Another client replaced the list without us: put ourselves back, or nobody encrypts
        // for this device.
        let inner = inner.clone();
        inner.spawner().spawn(async move {
            let published = async {
                publish_bundle(&inner, version).await?;
                publish_list(&inner, version).await
            };
            if let Err(error) = published.await {
                tracing::info!(%error, "couldn't republish our OMEMO device");
            }
        });
    }
}

/// Fetches bundles over PEP for the engine.
pub(crate) struct PepBundles {
    pub inner: Arc<Inner>,
}

/// The OMEMO 2 bundle of a device among fetched items: only the item named after the device
/// counts, whatever else a server answers with.
fn bundle_item(items: Vec<(Option<String>, Element)>, device_id: u32) -> Option<v2::Bundle> {
    let id = device_id.to_string();
    items
        .into_iter()
        .filter(|(item, _)| item.as_deref() == Some(id.as_str()))
        .find_map(|(_, payload)| v2::Bundle::try_from(payload).ok())
}

#[async_trait]
impl BundleFetcher for PepBundles {
    async fn fetch_bundle(&self, jid: &BareJid, device_id: u32) -> std::result::Result<Option<Bundle>, FetchError> {
        // The 0.3 node holds one item; ask for it whatever its id.
        let own = jid == self.inner.me();
        match pep::items(&self.inner, (!own).then_some(jid), &bundle_node(device_id), None, Some(1)).await {
            Ok(items) => Ok(items.into_iter().find_map(|(_, payload)| Bundle::try_from(payload).ok())),
            Err(XmppError::NotFound) => Ok(None),
            Err(error) => Err(Box::new(error)),
        }
    }

    async fn fetch_bundle_v2(
        &self,
        jid: &BareJid,
        device_id: u32,
    ) -> std::result::Result<Option<v2::Bundle>, FetchError> {
        let own = jid == self.inner.me();
        let item = device_id.to_string();
        match pep::items(&self.inner, (!own).then_some(jid), v2::BUNDLES_NODE, Some(&item), Some(1)).await {
            Ok(items) => Ok(bundle_item(items, device_id)),
            Err(XmppError::NotFound) => Ok(None),
            // The error's text says what failed, never what was fetched.
            Err(error) => Err(Box::new(error)),
        }
    }
}

/// A device's fingerprint from its published bundle, for devices we haven't talked to yet.
pub(crate) async fn bundle_fingerprint(
    inner: &Arc<Inner>,
    jid: &BareJid,
    device_id: u32,
    version: Version,
) -> Option<xenia_omemo::Fingerprint> {
    let fetcher = PepBundles { inner: inner.clone() };
    match version {
        Version::V03 => {
            let key = fetcher.fetch_bundle(jid, device_id).await.ok().flatten()?.identity_key?.data;
            let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
            hex.parse().ok()
        }
        Version::V2 => {
            let bundle = fetcher.fetch_bundle_v2(jid, device_id).await.ok().flatten()?;
            xenia_omemo::Fingerprint::of_ed25519(&bundle.ik)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(xml: &str) -> Element {
        xml.parse().expect("parses")
    }

    #[test]
    fn device_lists_prefer_the_current_item_and_skip_junk() {
        let items = vec![
            (Some("old".to_owned()), list("<list xmlns='eu.siacs.conversations.axolotl'><device id='9'/></list>")),
            (
                Some("current".to_owned()),
                list(
                    "<list xmlns='eu.siacs.conversations.axolotl'><device id='5'/><device id='5'/><device id='0'/></list>",
                ),
            ),
        ];
        assert_eq!(parse_device_list(items, Version::V03), Some(Listed { ids: vec![5], complete: true }));
        let junk = vec![(None, list("<list xmlns='urn:other'/>"))];
        assert_eq!(parse_device_list(junk, Version::V03), None);
    }

    #[test]
    fn omemo_2_device_lists_are_read_from_their_own_namespace() {
        let items = vec![(
            Some("current".to_owned()),
            list("<devices xmlns='urn:xmpp:omemo:2'><device id='12345'/><device id='4223' label='Gajim'/></devices>"),
        )];
        assert_eq!(parse_device_list(items.clone(), Version::V2).map(|l| l.ids), Some(vec![12345, 4223]));
        assert_eq!(parse_device_list(items, Version::V03), None);
    }

    #[test]
    fn an_omemo_2_bundle_is_only_taken_from_the_item_of_its_device() {
        let bundle = v2::Bundle { spk_id: 1, spk: [1; 32], spks: [2; 64], ik: [3; 32], prekeys: vec![(1, [4; 32])] };
        let item = |id: &str| (Some(id.to_owned()), Element::from(bundle.clone()));
        assert_eq!(bundle_item(vec![item("12")], 12), Some(bundle.clone()));
        assert_eq!(bundle_item(vec![item("13"), (None, Element::from(bundle.clone()))], 12), None);
        assert_eq!(bundle_item(vec![item("13"), item("12")], 12), Some(bundle));
    }

    fn v03_list(ids: impl Iterator<Item = u32>) -> Vec<(Option<String>, Element)> {
        let devices: String = ids.map(|i| format!("<device id='{i}'/>")).collect();
        vec![(None, list(&format!("<list xmlns='eu.siacs.conversations.axolotl'>{devices}</list>")))]
    }

    #[test]
    fn long_device_lists_are_read_whole_and_huge_ones_marked_incomplete() {
        let long = parse_device_list(v03_list(1..=500), Version::V03).expect("a list");
        assert_eq!((long.ids.len(), long.complete), (500, true));
        let huge = parse_device_list(v03_list(1..=5000), Version::V03).expect("a list");
        assert_eq!((huge.ids.len(), huge.complete), (MAX_READ_DEVICES, false));
    }

    // Keeping the numerically smallest ids dropped our own device from a long list of our own,
    // and republishing that cut list deleted other clients' entries.
    #[test]
    fn our_device_and_known_ones_survive_the_cap_and_a_long_list_is_never_cut_back() {
        let own = 0x7000_0000;
        let mut ids: Vec<u32> = (1..=100).collect();
        ids.push(own);
        let listed = Listed { ids: ids.clone(), complete: true };
        assert!(!needs_us(&listed, own), "we're in the list, past the cap");
        let preferred = [own, 99].into_iter().collect();
        let kept = cap_devices(&ids, &preferred);
        assert_eq!(kept.len(), store::MAX_DEVICES_PER_ACCOUNT);
        assert_eq!(&kept[..3], &[99, own, 1]);
        assert!(needs_us(&Listed { ids: vec![1, 2], complete: true }, own));
        assert!(!needs_us(&Listed { ids: vec![1, 2], complete: false }, own), "a list not read whole stays as it is");
    }
}
