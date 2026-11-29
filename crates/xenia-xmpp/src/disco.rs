//! Service discovery (XEP-0030) both ways: what we advertise, with entity capabilities
//! (XEP-0115 and XEP-0390), and what the server offers.

use jid::{BareJid, Jid};
use minidom::Element;
use xmpp_parsers::{
    caps::{self, Caps},
    data_forms::DataForm,
    disco::{DiscoInfoQuery, DiscoInfoResult, DiscoItemsQuery, DiscoItemsResult, Identity},
    ecaps2::{self, ECaps2},
    hashes::Algo,
    ns,
};

use crate::{
    account::Inner,
    error::Result,
    models::ServerInfo,
    payloads::{NODE_VCARD4, NS_COMMANDS, NS_CONFERENCE, NS_FALLBACK, NS_MODERATE, NS_REPLY, NS_RETRACT},
};

/// Where our capabilities hash points (XEP-0115 `node`).
pub(crate) const CAPS_NODE: &str = "https://xenia.chat";

/// The ad-hoc command that makes an invite (XEP-0401).
pub(crate) const NODE_INVITE: &str = "urn:xmpp:invite#invite";

/// Features this client supports, sorted for a stable hash.
pub(crate) fn our_features(inner: &Inner) -> Vec<String> {
    let mut features: Vec<String> = [
        ns::DISCO_INFO,
        ns::CAPS,
        ns::ECAPS2,
        ns::PING,
        ns::RECEIPTS,
        ns::DISPLAYED_MARKERS,
        ns::CHATSTATES,
        ns::MESSAGE_CORRECT,
        ns::REACTIONS,
        NS_RETRACT,
        NS_MODERATE,
        NS_REPLY,
        NS_FALLBACK,
        ns::OOB,
        NS_CONFERENCE,
        ns::MUC,
        ns::VERSION,
        "urn:xmpp:avatar:metadata+notify",
        "http://jabber.org/protocol/nick+notify",
        "urn:xmpp:bookmarks:1+notify",
    ]
    .iter()
    .map(|f| (*f).to_owned())
    .collect();
    features.push(format!("{NODE_VCARD4}+notify"));
    features.push(crate::omemo::DEVICE_LIST_NOTIFY.to_owned());
    if inner.config.omemo2 {
        features.push(crate::omemo::DEVICE_LIST_NOTIFY_V2.to_owned());
    }
    features.push(format!("{}+notify", crate::marks::NODE_MARKS));
    features.push(format!("{}+notify", crate::displayed::NODE_DISPLAYED));
    features.extend([crate::files::NS_SFS.to_owned(), crate::files::NS_FILE_METADATA.to_owned()]);
    features.sort();
    features.dedup();
    features
}

pub(crate) fn our_disco(inner: &Inner, node: Option<String>) -> DiscoInfoResult {
    let agent = &inner.config.user_agent;
    DiscoInfoResult {
        node,
        identities: vec![Identity::new("client", agent.device.as_str(), "en", agent.software.as_str())],
        features: our_features(inner).into_iter().collect(),
        extensions: Vec::new(),
    }
}

/// The capability elements for our presence: XEP-0115 (SHA-1, what most servers and clients
/// read) and XEP-0390 (SHA-256).
pub(crate) fn caps_elements(inner: &Inner) -> Vec<Element> {
    let disco = our_disco(inner, None);
    let mut out = Vec::new();
    if let Ok(hash) = caps::hash_caps(&caps::compute_disco(&disco), Algo::Sha_1) {
        out.push(Caps::new(CAPS_NODE, hash).into());
    }
    if let Ok(data) = ecaps2::compute_disco(&disco)
        && let Ok(hash) = ecaps2::hash_ecaps2(&data, Algo::Sha_256)
    {
        out.push(ECaps2::new(vec![hash]).into());
    }
    out
}

/// The node string other clients use to query our caps (`node#ver`).
pub(crate) fn caps_node_ver(inner: &Inner) -> Option<String> {
    let disco = our_disco(inner, None);
    let hash = caps::hash_caps(&caps::compute_disco(&disco), Algo::Sha_1).ok()?;
    Some(format!("{CAPS_NODE}#{}", hash.to_base64()))
}

pub(crate) async fn info(inner: &Inner, to: Jid, node: Option<&str>) -> Result<DiscoInfoResult> {
    let query = DiscoInfoQuery { node: node.map(str::to_owned) };
    let answer = inner.link.iq_get(Some(to), query).await?;
    answer
        .and_then(|el| DiscoInfoResult::try_from(el).ok())
        .ok_or_else(|| crate::error::XmppError::other("invalid disco#info answer"))
}

pub(crate) async fn items(inner: &Inner, to: Jid, node: Option<&str>) -> Result<DiscoItemsResult> {
    let query = DiscoItemsQuery { node: node.map(str::to_owned), rsm: None };
    let answer = inner.link.iq_get(Some(to), query).await?;
    answer
        .and_then(|el| DiscoItemsResult::try_from(el).ok())
        .ok_or_else(|| crate::error::XmppError::other("invalid disco#items answer"))
}

fn max_file_size(forms: &[DataForm]) -> Option<u64> {
    forms
        .iter()
        .filter(|f| f.form_type() == Some(ns::HTTP_UPLOAD))
        .flat_map(|f| f.fields.iter())
        .find(|field| field.var.as_deref() == Some("max-file-size"))
        .and_then(|field| field.values.first())
        .and_then(|v| v.trim().parse().ok())
}

/// Whether an entity takes uploads (XEP-0363), and up to what size.
fn upload_offer(info: &DiscoInfoResult) -> Option<Option<u64>> {
    info.features.contains(ns::HTTP_UPLOAD).then(|| max_file_size(&info.extensions))
}

/// How many of the server's items are asked whether they take uploads.
const MAX_COMPONENTS: usize = 32;

/// Learns what the server, its components and our account offer.
pub(crate) async fn discover_server(inner: &Inner, stream_features: &[String]) -> Result<ServerInfo> {
    let me: &BareJid = inner.me();
    let domain = Jid::from(BareJid::from_parts(None, me.domain()));
    let server = info(inner, domain.clone(), None).await?;
    let mut features: Vec<String> = server.features.iter().cloned().collect();
    features.extend(stream_features.iter().cloned());
    let account = info(inner, Jid::from(me.clone()), None).await.ok();
    if let Some(account) = &account {
        features.extend(account.features.iter().cloned());
    }
    let mut upload_service = None;
    let mut upload_max_bytes = None;
    if let Some(max) = upload_offer(&server) {
        upload_service = Some(BareJid::from_parts(None, me.domain()));
        upload_max_bytes = max;
    } else if let Ok(found) = items(inner, domain.clone(), None).await {
        // Asked together: one component that never answers mustn't hold up the rest.
        let components = found.items.iter().take(MAX_COMPONENTS).map(|item| async move {
            let offer = info(inner, item.jid.clone(), None).await.ok().as_ref().and_then(upload_offer);
            offer.map(|max| (item.jid.to_bare(), max))
        });
        let offers = futures_util::future::join_all(components).await;
        if let Some((service, max)) = offers.into_iter().flatten().next() {
            upload_service = Some(service);
            upload_max_bytes = max;
        }
    }
    let supports_invites = items(inner, domain, Some(NS_COMMANDS))
        .await
        .is_ok_and(|commands| commands.items.iter().any(|i| i.node.as_deref() == Some(NODE_INVITE)));
    features.sort();
    features.dedup();
    Ok(ServerInfo {
        supports_push: features.iter().any(|f| f == ns::PUSH),
        supports_mam: account.is_some_and(|a| a.features.contains(ns::MAM)),
        supports_invites,
        features,
        upload_service,
        upload_max_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disco(xml: &str) -> DiscoInfoResult {
        DiscoInfoResult::try_from(xml.parse::<Element>().expect("XML")).expect("disco#info")
    }

    #[test]
    fn prosody_file_share_names_its_limit_in_both_forms() {
        let info = disco(
            "<query xmlns='http://jabber.org/protocol/disco#info'>\
               <identity category='store' type='file' name='HTTP File Upload'/>\
               <feature var='urn:xmpp:http:upload:0'/>\
               <feature var='urn:xmpp:http:upload'/>\
               <x xmlns='jabber:x:data' type='result'>\
                 <field var='FORM_TYPE' type='hidden'><value>urn:xmpp:http:upload</value></field>\
                 <field var='max-file-size'><value>1</value></field>\
               </x>\
               <x xmlns='jabber:x:data' type='result'>\
                 <field var='FORM_TYPE' type='hidden'><value>urn:xmpp:http:upload:0</value></field>\
                 <field var='max-file-size'><value>104857600</value></field>\
               </x>\
             </query>",
        );
        assert_eq!(upload_offer(&info), Some(Some(104_857_600)));
    }

    #[test]
    fn a_service_without_a_limit_still_takes_files() {
        let info = disco(
            "<query xmlns='http://jabber.org/protocol/disco#info'>\
               <identity category='store' type='file'/>\
               <feature var='urn:xmpp:http:upload:0'/>\
             </query>",
        );
        assert_eq!(upload_offer(&info), Some(None));
    }

    #[test]
    fn rooms_and_the_legacy_namespace_alone_are_not_upload_services() {
        let rooms = disco(
            "<query xmlns='http://jabber.org/protocol/disco#info'>\
               <identity category='conference' type='text'/>\
               <feature var='http://jabber.org/protocol/muc'/>\
             </query>",
        );
        assert_eq!(upload_offer(&rooms), None);
        // The slots this engine asks for are XEP-0363 v0.3 and later.
        let legacy = disco(
            "<query xmlns='http://jabber.org/protocol/disco#info'>\
               <identity category='store' type='file'/>\
               <feature var='urn:xmpp:http:upload'/>\
             </query>",
        );
        assert_eq!(upload_offer(&legacy), None);
    }
}
