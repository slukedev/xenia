//! Device lists and bundles on PEP: publishing ours, following contacts' (through `+notify`
//! and on demand), and fetching bundles for the engine.

use std::sync::Arc;

use async_trait::async_trait;
use jid::BareJid;
use minidom::Element;
use xenia_omemo::{Bundle, BundleFetcher, DEVICE_LIST_NODE, Device, DeviceList, FetchError, bundle_node};

use crate::{
    account::Inner,
    error::{Result, XmppError},
    models::XmppEvent,
    pep, store,
    util::now_ms,
};

/// Device lists and bundles are public: anyone may start a session with us (XEP-0384 §5.3).
/// One item each, the current one.
const PUBLIC_SINGLE_ITEM: &[(&str, &str)] = &[("pubsub#access_model", "open"), ("pubsub#max_items", "1")];

/// Reads the device ids from a fetched or pushed device list node. Ids are bounded to what the
/// store keeps; junk items are skipped.
pub(crate) fn parse_device_list(items: Vec<(Option<String>, Element)>) -> Option<Vec<u32>> {
    // Conversations and everyone after it publish one item, "current"; take that first.
    let mut items = items;
    items.sort_by_key(|(id, _)| id.as_deref() != Some("current"));
    items.into_iter().find_map(|(_, payload)| {
        let list = DeviceList::try_from(payload).ok()?;
        let mut ids: Vec<u32> = list.devices.into_iter().map(|d| d.id).filter(|id| *id != 0).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.truncate(store::MAX_DEVICES_PER_ACCOUNT);
        Some(ids)
    })
}

async fn fetch_list(inner: &Inner, jid: Option<&BareJid>) -> Result<Option<Vec<u32>>> {
    match pep::items(inner, jid, DEVICE_LIST_NODE, None, None).await {
        Ok(items) => Ok(Some(parse_device_list(items).unwrap_or_default())),
        // No node, no such account, or no PEP there: no devices published.
        Err(XmppError::NotFound | XmppError::Unsupported { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Stores a device list and tells the app when it changed.
async fn remember(inner: &Inner, jid: &BareJid, devices: Vec<u32>) -> Result<()> {
    let key = jid.to_string();
    let now = now_ms();
    let changed = inner.store.call(move |c| store::set_device_list(c, &key, &devices, now)).await?;
    if changed {
        inner.emit(XmppEvent::DevicesChanged { jid: jid.clone() });
    }
    Ok(())
}

/// An account's devices: from the cache, else (or with `refresh`) from its PEP node.
pub(crate) async fn device_list(inner: &Inner, jid: &BareJid, refresh: bool) -> Result<Vec<u32>> {
    let key = jid.to_string();
    if !refresh && let Some(cached) = inner.store.call(move |c| store::device_list(c, &key)).await? {
        return Ok(cached);
    }
    let own = jid == inner.me();
    let fetched = fetch_list(inner, (!own).then_some(jid)).await?.unwrap_or_default();
    remember(inner, jid, fetched.clone()).await?;
    Ok(fetched)
}

/// Our other devices, as last published.
pub(crate) async fn own_other_devices(inner: &Inner) -> Result<Vec<u32>> {
    let own = inner.omemo.device_id();
    Ok(device_list(inner, inner.me(), false).await?.into_iter().filter(|id| *id != own).collect())
}

pub(crate) async fn publish_bundle(inner: &Inner) -> Result<()> {
    let bundle = inner.omemo.own_bundle().await.map_err(super::engine_error)?;
    let node = bundle_node(inner.omemo.device_id());
    pep::publish(inner, &node, Some("current"), bundle.into(), PUBLIC_SINGLE_ITEM).await
}

/// After every new session: our device in our device list (merged with the others there) and our
/// bundle, both public. Housekeeping that changes the bundle publishes it again.
pub(crate) async fn publish_own(inner: &Inner) -> Result<()> {
    let current = fetch_list(inner, None).await?;
    let devices = current.clone().unwrap_or_default();
    let list = DeviceList { devices: devices.iter().map(|&id| Device { id }).collect() };
    let published = match inner.omemo.own_device_list_update(current.is_some().then_some(&list)) {
        Some(update) => {
            pep::publish(inner, DEVICE_LIST_NODE, Some("current"), update.clone().into(), PUBLIC_SINGLE_ITEM).await?;
            update.devices.into_iter().map(|d| d.id).collect()
        }
        None => devices,
    };
    remember(inner, inner.me(), published).await?;
    inner.omemo.maintain().await.map_err(super::engine_error)?;
    publish_bundle(inner).await
}

/// Housekeeping, about daily: rotates the signed prekey and refills one-time prekeys, and
/// publishes the bundle when that changed it.
pub(crate) async fn maintain(inner: &Inner) -> Result<()> {
    if inner.omemo.maintain().await.map_err(super::engine_error)?.contains(&xenia_omemo::Version::V03) {
        publish_bundle(inner).await?;
    }
    Ok(())
}

/// A device list pushed to us (we advertise `+notify` for it).
pub(crate) async fn on_device_list_event(inner: &Arc<Inner>, from: &BareJid, items: Vec<(Option<String>, Element)>) {
    let Some(devices) = parse_device_list(items) else { return };
    let own = from == inner.me();
    let missing_ourselves = own && !devices.contains(&inner.omemo.device_id());
    if let Err(error) = remember(inner, from, devices).await {
        tracing::debug!(%error, "couldn't store a device list");
    }
    if missing_ourselves {
        // Another client replaced the list without us: put ourselves back, or nobody encrypts
        // for this device.
        let inner = inner.clone();
        tokio::spawn(async move {
            if let Err(error) = publish_own(&inner).await {
                tracing::info!(%error, "couldn't republish our OMEMO device");
            }
        });
    }
}

/// Fetches bundles over PEP for the engine.
pub(crate) struct PepBundles {
    pub inner: Arc<Inner>,
}

#[async_trait]
impl BundleFetcher for PepBundles {
    async fn fetch_bundle(&self, jid: &BareJid, device_id: u32) -> std::result::Result<Option<Bundle>, FetchError> {
        let own = jid == self.inner.me();
        let node = bundle_node(device_id);
        match pep::items(&self.inner, (!own).then_some(jid), &node, None, Some(1)).await {
            Ok(items) => Ok(items.into_iter().find_map(|(_, payload)| Bundle::try_from(payload).ok())),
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
) -> Option<xenia_omemo::Fingerprint> {
    let fetcher = PepBundles { inner: inner.clone() };
    let bundle = fetcher.fetch_bundle(jid, device_id).await.ok().flatten()?;
    let key = bundle.identity_key?.data;
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    hex.parse().ok()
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
        assert_eq!(parse_device_list(items), Some(vec![5]));
        let junk = vec![(None, list("<list xmlns='urn:other'/>"))];
        assert_eq!(parse_device_list(junk), None);
    }

    #[test]
    fn huge_device_lists_are_cut() {
        let devices: String = (1..=500).map(|i| format!("<device id='{i}'/>")).collect();
        let items = vec![(None, list(&format!("<list xmlns='eu.siacs.conversations.axolotl'>{devices}</list>")))];
        assert_eq!(parse_device_list(items).map(|d| d.len()), Some(store::MAX_DEVICES_PER_ACCOUNT));
    }
}
