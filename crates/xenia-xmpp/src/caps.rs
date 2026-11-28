//! What contacts' clients support: service discovery (XEP-0030) of their online devices, asked
//! lazily and cached by entity capabilities hash (XEP-0115) once the answer verifies.

use jid::{BareJid, FullJid, Jid, ResourcePart};
use xmpp_parsers::{
    caps::{self, Caps},
    disco::DiscoInfoResult,
    hashes::{Algo, Hash},
    ns,
    presence::Presence,
};

use crate::{
    XmppAccount,
    account::Inner,
    error::Result,
    models::PeerFeatures,
    omemo::{DEVICE_LIST_NOTIFY, DEVICE_LIST_NOTIFY_V2},
    payloads::{NS_REPLY, NS_RETRACT},
    store,
    util::payload,
};

/// The most devices of one contact asked about in one go.
const MAX_RESOURCES_ASKED: usize = 8;
/// The most features kept from one answer.
const MAX_FEATURES: usize = 512;

/// A device's advertised capabilities (XEP-0115 `<c/>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CapsRef {
    pub node: String,
    pub algo: Algo,
    pub ver: Vec<u8>,
}

impl CapsRef {
    pub fn from_presence(presence: &Presence) -> Option<Self> {
        let caps = payload::<Caps>(&presence.payloads, "c", ns::CAPS)?;
        // SHA-1 is what everyone sends; anything weaker can't be checked.
        matches!(caps.hash, Algo::Sha_1 | Algo::Sha_256 | Algo::Sha_512).then_some(Self {
            node: caps.node,
            algo: caps.hash,
            ver: caps.ver,
        })
    }

    /// The cache key: the algorithm and the verification string.
    fn key(&self) -> String {
        let hash = Hash::new(self.algo.clone(), self.ver.clone());
        format!("{}:{}", String::from(self.algo.clone()), hash.to_base64())
    }

    fn node_ver(&self) -> String {
        let hash = Hash::new(self.algo.clone(), self.ver.clone());
        format!("{}#{}", self.node, hash.to_base64())
    }

    /// The answer hashes to the advertised string, so it can stand for every device that
    /// advertises it.
    fn verifies(&self, info: &DiscoInfoResult) -> bool {
        let mut unnoded = info.clone();
        unnoded.node = None;
        caps::hash_caps(&caps::compute_disco(&unnoded), self.algo.clone()).is_ok_and(|hash| hash.hash == self.ver)
    }
}

fn features_of(info: &DiscoInfoResult) -> Vec<String> {
    let mut features: Vec<String> = info.features.iter().take(MAX_FEATURES).cloned().collect();
    features.sort();
    features
}

/// One device's features: from the cache when its hash is known, else asked and, when the
/// answer verifies, cached.
async fn device_features(inner: &Inner, full: &FullJid, caps: Option<&CapsRef>) -> Option<Vec<String>> {
    if let Some(caps) = caps {
        let key = caps.key();
        if let Ok(Some(cached)) = inner.store.call(move |c| store::caps_features(c, &key)).await {
            return Some(cached);
        }
    }
    let node = caps.map(CapsRef::node_ver);
    let info = crate::disco::info(inner, Jid::from(full.clone()), node.as_deref()).await.ok()?;
    let features = features_of(&info);
    if let Some(caps) = caps.filter(|c| c.verifies(&info)) {
        let (key, saved) = (caps.key(), features.clone());
        let _ = inner.store.call(move |c| store::set_caps_features(c, &key, &saved)).await;
    }
    Some(features)
}

pub(crate) fn summarize(feature_sets: &[Vec<String>]) -> PeerFeatures {
    let any = |feature: &str| feature_sets.iter().any(|set| set.iter().any(|f| f == feature));
    PeerFeatures {
        known: !feature_sets.is_empty(),
        receipts: any(ns::RECEIPTS),
        markers: any(ns::DISPLAYED_MARKERS),
        corrections: any(ns::MESSAGE_CORRECT),
        reactions: any(ns::REACTIONS),
        retractions: any(NS_RETRACT),
        replies: any(NS_REPLY),
        omemo: any(DEVICE_LIST_NOTIFY) || any(DEVICE_LIST_NOTIFY_V2),
    }
}

impl XmppAccount {
    /// What the contact's online devices support (reactions, receipts, read markers,
    /// corrections, retractions, replies, OMEMO), for the UI to offer or explain. Asks each
    /// online device once per capability set, then answers from the cache.
    pub async fn peer_features(&self, jid: &BareJid) -> Result<PeerFeatures> {
        let resources: Vec<(String, Option<CapsRef>)> = {
            let rt = self.inner.rt();
            rt.presence
                .get(jid)
                .map(|devices| {
                    devices.iter().take(MAX_RESOURCES_ASKED).map(|(r, p)| (r.clone(), p.caps.clone())).collect()
                })
                .unwrap_or_default()
        };
        let mut sets = Vec::with_capacity(resources.len());
        for (resource, caps) in resources {
            let Ok(resource) = ResourcePart::new(&resource) else { continue };
            let full = jid.with_resource(&resource);
            if let Some(features) = device_features(&self.inner, &full, caps.as_ref()).await {
                sets.push(features);
            }
        }
        Ok(summarize(&sets))
    }
}

#[cfg(test)]
mod tests {
    use xmpp_parsers::disco::{DiscoInfoResult, Identity};

    use super::*;

    fn disco(features: &[&str]) -> DiscoInfoResult {
        DiscoInfoResult {
            node: None,
            identities: vec![Identity::new("client", "phone", "en", "Test")],
            features: features.iter().map(|f| (*f).to_owned()).collect(),
            extensions: Vec::new(),
        }
    }

    #[test]
    fn an_answer_verifies_against_its_hash() {
        let info = disco(&[ns::DISCO_INFO, ns::REACTIONS]);
        let hash = caps::hash_caps(&caps::compute_disco(&info), Algo::Sha_1).expect("hashes");
        let caps = CapsRef { node: "https://example.org".into(), algo: Algo::Sha_1, ver: hash.hash };
        assert!(caps.verifies(&info));
        assert!(!caps.verifies(&disco(&[ns::DISCO_INFO])), "a different answer doesn't pass for it");
    }

    #[test]
    fn features_count_when_any_device_has_them() {
        let summary =
            summarize(&[vec![ns::RECEIPTS.to_owned()], vec![ns::REACTIONS.to_owned(), DEVICE_LIST_NOTIFY.to_owned()]]);
        assert!(summary.known && summary.receipts && summary.reactions && summary.omemo);
        assert!(!summary.corrections);
        assert_eq!(summarize(&[]), PeerFeatures::default());
    }
}
