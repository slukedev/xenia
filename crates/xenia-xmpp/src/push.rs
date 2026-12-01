//! Push notifications (XEP-0357): telling the server which app server to wake us through, and
//! registering this device with an app server that speaks the p2 registration commands
//! (XEP-0050 `register-push-apns`), such as Quark's on `push.<domain>`.
//!
//! The app server itself, and the gateway behind it that holds the APNs key, are the host's
//! business: this module only finds one, registers a device token with it and enables pushes
//! through what it answers.

use jid::{BareJid, Jid};
use xmpp_parsers::{
    data_forms::{DataForm, DataFormType, Field},
    ns,
    push::{Disable, Enable},
};

use crate::{
    XmppAccount,
    error::{Result, XmppError},
    limits::clean_id,
    payloads::{Command, NS_COMMANDS},
};

/// The registration command for Apple devices (Conversations' p2 app server format).
pub const NODE_REGISTER_APNS: &str = "register-push-apns";
/// Its counterpart, which forgets a device.
pub const NODE_UNREGISTER_APNS: &str = "unregister-push-apns";

/// Components of the server looked at when searching for an app server.
const MAX_COMPONENTS: usize = 32;

/// What an app server is told about this device. Nothing here names the account's address:
/// `account` is a label of the app's own that comes back with every wake-up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApnsRegistration {
    /// The APNs device token, lowercase hex.
    pub token: String,
    /// Stable for this install and account, so registering again replaces the entry.
    pub device_id: String,
    /// The app's bundle ID.
    pub topic: Option<String>,
    /// `production` or `sandbox`.
    pub environment: Option<String>,
    /// The app's label for the account.
    pub account: Option<String>,
}

/// Where an app server publishes wake-ups for this device, to pass to `enable_push`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushNode {
    pub jid: BareJid,
    pub node: String,
    /// Shared with the app server; travels only in the publish options.
    pub secret: Option<String>,
}

impl XmppAccount {
    /// Registers this device for pushes through `app_server` under `node`. `secret`, when the
    /// app server wants one, travels in the publish options (and so never in our database).
    pub async fn enable_push(&self, app_server: &BareJid, node: &str, secret: Option<&str>) -> Result<()> {
        let node = clean_id(node).ok_or_else(|| crate::XmppError::invalid("push node"))?;
        let form = secret.map(|secret| {
            DataForm::new(
                DataFormType::Submit,
                "http://jabber.org/protocol/pubsub#publish-options",
                vec![Field::text_single("secret", secret)],
            )
        });
        let enable = Enable { jid: app_server.clone(), node: Some(node), form };
        self.inner.link.iq_set(None, enable).await.map(|_| ())
    }

    /// Stops pushes through `app_server` (for `node`, or all of this account's there).
    pub async fn disable_push(&self, app_server: &BareJid, node: Option<&str>) -> Result<()> {
        let disable = Disable { jid: app_server.clone(), node: node.map(str::to_owned) };
        self.inner.link.iq_set(None, disable).await.map(|_| ())
    }

    /// Finds an app server among the account's server's components (disco#items) that takes
    /// Apple devices: a `pubsub/push` identity offering the `register-push-apns` command.
    /// `None` when the server has none, which is no error: pushes are then unavailable.
    pub async fn find_push_app_server(&self) -> Result<Option<BareJid>> {
        let domain = Jid::from(BareJid::from_parts(None, self.jid().domain()));
        let items = crate::disco::items(&self.inner, domain, None).await?;
        for item in items.items.iter().take(MAX_COMPONENTS) {
            // Only components: a node or a resource is something else (a room, a user).
            if item.jid.node().is_some() || item.jid.resource().is_some() || item.node.is_some() {
                continue;
            }
            if self.is_apns_app_server(&item.jid.to_bare()).await {
                return Ok(Some(item.jid.to_bare()));
            }
        }
        Ok(None)
    }

    /// Whether `jid` is an app server Apple devices can register with.
    pub async fn is_apns_app_server(&self, jid: &BareJid) -> bool {
        let Ok(info) = crate::disco::info(&self.inner, Jid::from(jid.clone()), None).await else { return false };
        if !info.identities.iter().any(|i| i.category == "pubsub" && i.type_ == "push") {
            return false;
        }
        crate::disco::items(&self.inner, Jid::from(jid.clone()), Some(NS_COMMANDS))
            .await
            .is_ok_and(|commands| commands.items.iter().any(|i| i.node.as_deref() == Some(NODE_REGISTER_APNS)))
    }

    /// Registers this device with `app_server`. Registering again with the same device id keeps
    /// the node and issues a new secret, so follow it with [`enable_push`](Self::enable_push).
    pub async fn register_apns(&self, app_server: &BareJid, registration: &ApnsRegistration) -> Result<PushNode> {
        let token = registration.token.to_ascii_lowercase();
        if token.len() < 32 || token.len() > 200 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(XmppError::invalid("push token"));
        }
        let mut fields = vec![
            Field::text_single("token", &token),
            Field::text_single("device-id", checked_value(&registration.device_id)?),
        ];
        for (var, value) in [
            ("topic", &registration.topic),
            ("environment", &registration.environment),
            ("account", &registration.account),
        ] {
            if let Some(value) = value {
                fields.push(Field::text_single(var, checked_value(value)?));
            }
        }
        let answer = self.run_command(app_server, NODE_REGISTER_APNS, fields).await?;
        let value = |var: &str| {
            answer
                .iter()
                .find(|f| f.var.as_deref() == Some(var))
                .and_then(|f| f.values.first())
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let jid = value("jid")
            .and_then(|j| BareJid::new(&j).ok())
            .ok_or_else(|| XmppError::other("the app server named no node service"))?;
        let node = value("node")
            .and_then(|n| clean_id(&n))
            .ok_or_else(|| XmppError::other("the app server returned no node"))?;
        Ok(PushNode { jid, node, secret: value("secret") })
    }

    /// Asks `app_server` to forget this device. One it never knew is fine.
    pub async fn unregister_apns(&self, app_server: &BareJid, device_id: &str) -> Result<()> {
        let fields = vec![Field::text_single("device-id", checked_value(device_id)?)];
        match self.run_command(app_server, NODE_UNREGISTER_APNS, fields).await {
            Ok(_) | Err(XmppError::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Executes a command in one step with a submitted form and returns the fields of the form
    /// in its answer.
    async fn run_command(&self, to: &BareJid, node: &str, fields: Vec<Field>) -> Result<Vec<Field>> {
        let form = DataForm { type_: DataFormType::Submit, title: None, instructions: None, fields };
        let command = Command {
            node: node.to_owned(),
            action: Some("complete".into()),
            sessionid: None,
            status: None,
            payloads: vec![form.into()],
        };
        let answer = self.inner.link.iq_set(Some(Jid::from(to.clone())), command).await?;
        let command = answer
            .and_then(|el| Command::try_from(el).ok())
            .ok_or_else(|| XmppError::other("the command returned nothing"))?;
        if command.status.as_deref() != Some("completed") {
            return Err(XmppError::other("the command didn't complete"));
        }
        Ok(command
            .payloads
            .into_iter()
            .filter(|p| p.is("x", ns::DATA_FORMS))
            .filter_map(|p| DataForm::try_from(p).ok())
            .flat_map(|f| f.fields)
            .collect())
    }
}

/// A value for a registration field: short, one line, no spaces.
fn checked_value(value: &str) -> Result<&str> {
    let ok = !value.is_empty() && value.len() <= 128 && !value.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok { Ok(value) } else { Err(XmppError::invalid("push registration field")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_values_are_single_short_words() {
        assert!(checked_value("6f9619ff-8b86-d011-b42d-00c04fc964ff").is_ok());
        assert!(checked_value("").is_err());
        assert!(checked_value("two words").is_err());
        assert!(checked_value("line\nbreak").is_err());
        assert!(checked_value(&"x".repeat(129)).is_err());
    }
}
