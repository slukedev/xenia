//! Push for XMPP accounts: this device registered with a push app server that relays wake-ups
//! to Xenia's gateway (Quark's on `push.<domain>`, the XEP-0050 `register-push-apns` command),
//! then enabled on the account's own server (XEP-0357) with the node and secret it answered.
//!
//! The registration names the account by its `AccountId` (a random UUID, never the address),
//! which the gateway forwards as `account_id` like a Matrix push, so the notification extension
//! opens the right account. Registering again on every launch is cheap: the app server keeps
//! the node for the same device id and issues a new secret, which is enabled again. A server
//! without an app server simply has no push; that's looked up once per server, not on every
//! launch.

use xenia_xmpp::{ApnsRegistration, BareJid, XmppAccount};

use super::state::{LocalState, PushState};
use crate::{ids::AccountId, network::PushTarget};

/// The APNs topic (the app's bundle ID) and environment for a pusher app ID like
/// "dev.xenia.matrix.ios.dev": builds from Xcode are sandbox, the others production.
pub(crate) fn apns_topic_and_environment(app_id: &str) -> (String, &'static str) {
    let (base, environment) = match app_id.strip_suffix(".dev") {
        Some(base) => (base, "sandbox"),
        None => (app_id, "production"),
    };
    let topic = base.strip_suffix(".ios").or_else(|| base.strip_suffix(".mac")).unwrap_or(base);
    (topic.to_owned(), environment)
}

/// Registers this device for the account's pushes. Returns whether the account has push.
pub(crate) async fn register(
    account: &XmppAccount,
    state: &LocalState,
    account_id: &AccountId,
    target: &PushTarget,
) -> bool {
    let domain = account.jid().domain().to_string();
    let saved = state.get();
    let known = saved.push.as_ref().and_then(|p| BareJid::new(&p.app_server).ok());
    let app_server = match known {
        Some(server) if account.is_apns_app_server(&server).await => Some(server),
        _ if saved.no_push_on.as_deref() == Some(domain.as_str()) && saved.push.is_none() => None,
        _ => match account.find_push_app_server().await {
            Ok(found) => found,
            Err(error) => {
                tracing::info!("Couldn't look for an XMPP push server: {error}");
                return saved.push.is_some();
            }
        },
    };
    let Some(app_server) = app_server else {
        state
            .change(|s| {
                s.push = None;
                s.no_push_on = Some(domain);
            })
            .await;
        return false;
    };
    let (topic, environment) = apns_topic_and_environment(&target.registration.app_id);
    let registration = ApnsRegistration {
        token: target.registration.push_key.to_ascii_lowercase(),
        // Already a random ID per account on this device.
        device_id: account_id.to_string(),
        topic: Some(topic),
        environment: Some(environment.to_owned()),
        account: Some(account_id.to_string()),
    };
    let node = match account.register_apns(&app_server, &registration).await {
        Ok(node) => node,
        Err(error) => {
            tracing::warn!("The XMPP push server refused this device: {error}");
            return true;
        }
    };
    if let Err(error) = account.enable_push(&node.jid, &node.node, node.secret.as_deref()).await {
        tracing::warn!("The XMPP server didn't enable pushes: {error}");
        return true;
    }
    state
        .change(|s| {
            s.no_push_on = None;
            s.push = Some(PushState {
                app_server: app_server.to_string(),
                service: node.jid.to_string(),
                node: node.node.clone(),
                token: registration.token.clone(),
                device_id: registration.device_id.clone(),
            });
        })
        .await;
    true
}

/// Stops this device's pushes: on the account's server, and at the app server.
pub(crate) async fn unregister(account: &XmppAccount, state: &LocalState, _push_key: &str) {
    let Some(push) = state.get().push else { return };
    if let Ok(service) = BareJid::new(&push.service)
        && let Err(error) = account.disable_push(&service, Some(&push.node)).await
    {
        tracing::info!("Couldn't disable an XMPP account's pushes: {error}");
    }
    if let Ok(app_server) = BareJid::new(&push.app_server)
        && let Err(error) = account.unregister_apns(&app_server, &push.device_id).await
    {
        tracing::info!("Couldn't unregister from an XMPP push server: {error}");
    }
    state.change(|s| s.push = None).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_ids_give_the_bundle_and_the_environment() {
        assert_eq!(apns_topic_and_environment("dev.xenia.matrix.ios"), ("dev.xenia.matrix".into(), "production"));
        assert_eq!(apns_topic_and_environment("dev.xenia.matrix.ios.dev"), ("dev.xenia.matrix".into(), "sandbox"));
        assert_eq!(apns_topic_and_environment("dev.xenia.matrix.mac.dev"), ("dev.xenia.matrix".into(), "sandbox"));
    }
}
