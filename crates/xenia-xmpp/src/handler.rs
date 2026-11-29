//! Everything the server sends us, in order, plus the work after each (re)connect.

use std::sync::Arc;

use jid::{FullJid, Jid};
use minidom::Element;
use tokio_xmpp::Stanza;
use xmpp_parsers::{
    carbons,
    disco::DiscoInfoQuery,
    iq::Iq,
    ns,
    stanza_error::{DefinedCondition, ErrorType, StanzaError},
    stream_features::StreamFeatures,
    version::VersionResult,
};

use crate::{account::Inner, connection::Inbound, disco, models::XmppEvent};

pub(crate) async fn handle(inner: &Arc<Inner>, item: Inbound) {
    match item {
        Inbound::Online { bound, features, resumed } => on_online(inner, bound, *features, resumed),
        Inbound::Stanza(stanza) => match *stanza {
            Stanza::Iq(iq) => handle_iq(inner, iq).await,
            Stanza::Message(message) => crate::chat::handle_message(inner, message).await,
            Stanza::Presence(presence) => crate::contacts::handle_presence(inner, presence).await,
        },
    }
}

fn on_online(inner: &Arc<Inner>, bound: FullJid, features: StreamFeatures, resumed: bool) {
    tracing::info!(resumed, "online");
    if !resumed {
        let mut rt = inner.rt();
        rt.sm_enabled = features.stream_management.is_some();
        rt.presence.clear();
        for room in rt.rooms.values_mut() {
            room.joined = false;
            room.occupants.clear();
        }
    }
    let stream_features: Vec<String> = features
        .others
        .iter()
        .filter_map(|el| {
            if el.is("csi", ns::CSI) {
                Some(ns::CSI.to_owned())
            } else if el.is("ver", "urn:xmpp:features:rosterver") {
                Some("urn:xmpp:features:rosterver".to_owned())
            } else {
                None
            }
        })
        .collect();
    let inner = inner.clone();
    inner.spawner().spawn(async move {
        if resumed {
            after_resume(&inner).await;
        } else {
            after_connect(&inner, &bound, &stream_features).await;
        }
    });
}

fn report(inner: &Inner, what: &str, result: crate::Result<()>) {
    if let Err(error) = result {
        tracing::warn!(%error, what, "post-connect step failed");
        if !matches!(error, crate::XmppError::NotConnected) {
            inner.emit(XmppEvent::Error(error));
        }
    }
}

async fn after_connect(inner: &Arc<Inner>, _bound: &FullJid, stream_features: &[String]) {
    inner.rt().server.features = stream_features.to_vec();
    // Carbons first, so nothing sent from another device in the meantime is missed.
    let carbons: Element = carbons::Enable.into();
    report(inner, "carbons", inner.link.iq_set(None, carbons).await.map(|_| ()));
    report(inner, "roster", crate::contacts::fetch_roster(inner).await);
    crate::contacts::send_own_presence(inner);
    match disco::discover_server(inner, stream_features).await {
        Ok(info) => {
            inner.rt().server = info;
            inner.emit(XmppEvent::ServerDiscovered);
        }
        Err(error) => report(inner, "discovery", Err(error)),
    }
    if inner.rt().inactive {
        crate::account::send_csi(inner, false);
    }
    report(inner, "blocklist", crate::contacts::fetch_blocklist(inner).await);
    // Before the archives: messages they bring that another device read arrive read.
    report(inner, "read positions", crate::displayed::sync(inner).await);
    // Before the archive: once it's synced, contacts can encrypt for this device.
    report(inner, "OMEMO", crate::omemo::publish_own(inner).await);
    report(inner, "own archive", crate::mam::catch_up(inner, None).await);
    report(inner, "bookmarks", crate::pep::fetch_bookmarks(inner).await);
    report(inner, "conversation marks", crate::marks::sync(inner).await);
    crate::muc::rejoin_all(inner).await;
    crate::chat::flush_outbox(inner).await;
    // After the archives: the sessions they brought may read what failed before.
    crate::chat::retry_decryptions(inner).await;
}

async fn after_resume(inner: &Arc<Inner>) {
    if inner.rt().inactive {
        crate::account::send_csi(inner, false);
    }
    crate::muc::self_ping_all(inner).await;
}

fn reply(inner: &Inner, to: Option<Jid>, id: String, payload: Option<Element>) {
    inner.link.send_now(Iq::Result { from: None, to, id, payload });
}

fn reply_error(inner: &Inner, to: Option<Jid>, id: String, condition: DefinedCondition) {
    let error = StanzaError::new(ErrorType::Cancel, condition, "en", "");
    inner.link.send_now(Iq::Error { from: None, to, id, error, payload: None });
}

/// From our own account or the server itself (roster and blocklist pushes).
pub(crate) fn from_own_account(inner: &Inner, from: Option<&Jid>) -> bool {
    match from {
        None => true,
        Some(from) => from.resource().is_none() && from.to_bare() == *inner.me(),
    }
}

async fn handle_iq(inner: &Arc<Inner>, iq: Iq) {
    match iq {
        Iq::Get { from, id, payload, .. } => {
            if payload.is("query", ns::DISCO_INFO) {
                let node = DiscoInfoQuery::try_from(payload).ok().and_then(|q| q.node);
                let ours = disco::caps_node_ver(inner);
                if node.is_some() && node != ours {
                    return reply_error(inner, from, id, DefinedCondition::ItemNotFound);
                }
                let info: Element = disco::our_disco(inner, node).into();
                reply(inner, from, id, Some(info));
            } else if payload.is("ping", ns::PING) {
                reply(inner, from, id, None);
            } else if payload.is("query", ns::VERSION) {
                let agent = &inner.config.user_agent;
                let version = VersionResult { name: agent.software.clone(), version: agent.version.clone(), os: None };
                reply(inner, from, id, Some(version.into()));
            } else {
                reply_error(inner, from, id, DefinedCondition::ServiceUnavailable);
            }
        }
        Iq::Set { from, id, payload, .. } => {
            let own = from_own_account(inner, from.as_ref());
            if own && payload.is("query", ns::ROSTER) {
                crate::contacts::apply_roster_push(inner, payload).await;
                reply(inner, from, id, None);
            } else if own && (payload.is("block", ns::BLOCKING) || payload.is("unblock", ns::BLOCKING)) {
                crate::contacts::apply_blocklist_push(inner, payload).await;
                reply(inner, from, id, None);
            } else {
                reply_error(inner, from, id, DefinedCondition::ServiceUnavailable);
            }
        }
        // Answers to requests nobody waits for any more (timed out, or our keepalive pings).
        Iq::Result { .. } | Iq::Error { .. } => {}
    }
}
